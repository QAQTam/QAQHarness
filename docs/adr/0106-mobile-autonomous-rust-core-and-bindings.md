# ADR-0106 移动端独立自治 Rust 内核与 GPUI 渲染前端基线（QAQHarness Mobile 重写）

状态: `已采纳（未实施）`（仅决策定稿，代码未动；禁止读成已完成） · 初始决策日期 2026-12-31 · 决策人 仓库所有者

> **修订记录**
> - **v1（2026-12-31 早些时候）**：初版定首期 UI 用 ArkUI + Compose 薄投影，鸿蒙走上游 `napi 3.18.0`、Android 走 UniFFI `0.33.0` 逐方法桥接。
> - **v2（2026-12-31，本版现行全文）**：所有者拍板**力推移动端 GPUI 渲染前端**——鸿蒙用 **`gpui-ohos`**（`ohos-rs/gpui-ohos`）、Android 用 **`gpui-mobile`**（`itsbalamurali/gpui-mobile`）；**Android 先行铺开改动**；**鸿蒙侧由所有者本人花数天适配上游 `gpui-ohos`**，适配完成前不阻塞 Android。据此重写 crate 拓扑（改为 `qaqh-mobile-core` + `qaqh-mobile-ui-gpui` 共享 GPUI 视图层 + 两端极薄宿主 crate）、宿主与桥接规范、GPUI 版本与 beta 治理规则以及 Phase 落地顺序。保留不变的决策：M2 手机端本机大脑（独立产品、首期不连电脑）、品牌 `QAQHarness` 与包名 `io.qaqharness.android` / `io.qaqharness.ohos`、文档处理与移动权限自实现工具模型、`qaqh-llm` TLS 分治复用、ADR-0042 松口边界、`rc == stable` 对 GPUI 闭包外所有依赖的严格执行。

- **线缆影响**：首期**零网络/跨进程 wire 变更**——移动端本机自治运行，不开 TCP/HTTP/QUIC 监听端口，不改 `qaqh-protocol` 的 `PROTOCOL_REV` / `SCHEMA_VERSION` / `PROTOCOL_FINGERPRINT`。未来桌面↔移动互联另立 ADR 并显式 bump `PROTOCOL_REV`。
- **作用域**：`mobile/` 下重写的鸿蒙端与 Android 端、两端共享的 GPUI 视图层与 Rust 移动内核；桌面端（`desktop/`、`qaqh-gpui-*`）、`core` 服务端 RingingV3 主栈不在废止范围内（仅按本 ADR §G 对 `qaqh-llm` 做局部 TLS 配置修订）。
- **支撑评估材料**：[mobile/docs/eval-gpui-ohos-and-gpui-mobile.md](../../mobile/docs/eval-gpui-ohos-and-gpui-mobile.md)（`gpui-ohos` / `gpui-mobile` 源码静态审计报告与风险/测试矩阵；本 ADR 采纳 GPUI 方向，其硬测试项作为实施期红→绿验收门禁）。

---

## 1. 背景（仅写已核实的代码、上游仓库与工具链事实）

1. **所有者的产品与技术决策（2026-12-31 会话拍板，含最新修订）**：
   - 品牌统一为 **`QAQHarness`**（无连字符）。包名：Android = **`io.qaqharness.android`**，HarmonyOS = **`io.qaqharness.ohos`**（鸿蒙不允许与 Android 包名相同，刻意不同）。新包名即全新应用身份。
   - 在 `mobile/` 设计一套移动端专用 Rust 核心（M2 本机大脑），初期作为**独立产品**，不直接连接电脑；负责基本文档处理与简单工具调用，shell 能力后续研判。初期工具按移动端权限模型自实现；桌面与移动端互动后续再设计，允许 QUIC 等轻量协议并松口部分 ADR。
   - **最新拍板**：渲染前端力推 **GPUI**——鸿蒙用 `gpui-ohos`、Android 用 `gpui-mobile`；**先铺开 Android 改动**；鸿蒙上游适配由**所有者本人用数天完成**。修订 ADR 由代理负责。
   - 依赖总体要求“最新版库、不引入老库、确保 `rc == stable`”（其口径与 GPUI 特殊依赖的协调规则见 §J，非 GPUI 依赖绝不放宽）。
2. **旧移动端与后端现状（已验证）**：
   - 后端已物理删除 RingingV2（`/ringing/v2`、`leases/renew`、`driver/claim` 非测试代码 0 命中），`qaqh-core` 生产只绑 `LocalIpcListener`（`core/crates/qaqh-core/src/runtime/mod.rs#L189-L196`），无 TCP/HTTP 监听。旧鸿蒙 `mobile/harmony` 停留在 `RINGING_V2_VERSION = 2` 与 `driverClaim` 抢席逻辑上，今天必然连不上。ADR-0048（`已采纳 · 已实施 · 永久废除`）永久废除 driver seat。
   - 现有 Android 内嵌桌面 `qaqh-core` 无头运行时（`ConnectionService.kt#L95-L104`），经 `core/crates/qaqh-ffi`（UniFFI `0.32.2`）暴露：19/31 事件被压成 Debug `Other` 字符串、Blob 变 `"[blob:hash]"` 占位，`CoreClient.kt` 存在固定 `emptyList()`、假 `accepted`、`ONCE` 硬编码；原生工具走进程级全局静态 `HOST_TOOL_FACTORIES`（每次 `clear()`）与 `args_json: String` 回调。
   - 旧 `core/crates/qaqh-harmony-napi` 引用已删除的 `qaqh_client::v2` 符号，被 workspace `exclude` 且整 crate 套 `#![cfg(target_env = "ohos")]` 造成宿主假绿，App 从未依赖。`mobile/harmony/smoke/napi-core` 写死 `E:/qaqh-backend` 与已删除的 `qaqh-ringing`，且是嵌套在 `mobile/` 下的独立 `Cargo.toml`（建 `mobile/Cargo.toml` workspace 前不删会直接报 Cargo 成员错误）。
   - `scripts/hard-standard-static.sh` 第 80、126、331–332 行三处豁免 `qaqh-ffi/` 与 `qaqh-harmony-napi/`，且不扫描 `mobile/` 下代码。`mobile/` 当前无根 Cargo workspace；`scripts/bump-version.py` 与 `justfile:362-364` 只覆盖 `github/core/desktop/tui/pets` 5 个 workspace。
   - 桌面 GPUI 基线（`desktop/Cargo.toml` 与 `desktop/Cargo.lock` 实证）：`gpui-kit = "=1.2.0"`（2026-12-28 crates.io 发布）→ 内部锁 `gpui = "=0.3.0"`（2026-12-09 发布）+ `gpui-base`/`gpui-component 1.2.0` + `gpui_renderer_wgpu 0.3.0` + `wgpu 31.0.1`。`gpui-kit`/`gpui-component` 的 feature 名 `"gpui-pre"` 实际开启的依赖**包名是 `gpui`**（`dep:gpui`），与独立 crate 包名 `gpui-pre` 完全不同。Zed 官方在 crates.io 无 `gpui_platform_android` / `gpui_platform_ohos`（均 404）。桌面 `qaqh-gpui-session`（50,487 行）直接依赖 `qaqh-github`、`alacritty_terminal` 和连 PC daemon 的 `qaqh-gpui-wire`，**不能直接搬到本机自治手机上**。
3. **GPUI 平台后端审计事实（详细证据见评估报告，此处列决策依赖的关键硬事实）**：
   - ** crates.io 包陷阱**：crates.io 的 `gpui-mobile 0.1.0` 是**占名空壳**（`[dependencies]` 为 0，只编 `momentum` 模块，注释自承 *reserves the crate name*）；crates.io 的 `gpui-ohos 0.0.1-beta.3`（2026-12-08）依赖的是 `gpui-pre =0.3.12`（与桌面 `gpui` 不同源）。`longbridge/gpui-mobile` 的 crate `gpui-pre-mobile` 依赖独立 crate `gpui-pre =0.3.10` 与 `wgpu 30.0.1`，与桌面不同源且自承实验未完成。
   - **git `main` 同源事实**：
     - `itsbalamurali/gpui-mobile`（审计 `main` commit `311927178ddaf611a997b2f0db39483d9f093350`，Apache-2.0 可选的三许可证 `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`）依赖 `gpui = "=0.3.0"`（`default-features = false`）+ `gpui_renderer_wgpu = "=0.3.0"` + `wgpu 31.0.1` + `jni 0.22` + `android-activity 0.6.1`（`native-activity`）+ `accesskit_android =0.7.5`（`embedded-dex`）。crate 本身**零 `reqwest` 依赖**；其 `example/Cargo.toml` 额外引了 `reqwest 0.12.15` 和 git 版 `gpui-kit-native-http`（示例胶水，禁止照抄进业务 App）。
     - `ohos-rs/gpui-ohos`（审计 `main` commit `7bf286ddff725b796417e00bf6ef37660c4fdf12`，`MIT OR Apache-2.0`）自 12-17 起依赖 `gpui = "=0.3.0"`（`default-features = false`）+ `wgpu = 31.0.1`（Vulkan + GLES）+ `napi-ohos = =1.2.0` + `napi-derive-ohos = =1.2.0` + `openharmony-ability = 1.0.0-beta.9` 及 9 个非音频 `openharmony-ability-plugin-*`（`1.0.0-beta.*`）。`fast` feature 会把 `gpui` 别名到 `gpui-fast =0.1.23`（与桌面 `gpui-fast 0.1.25` 版本错位）。
   - **宿主与入口（上游源码逐行核实）**：
     - **Android**：`GpuiInputActivity`（`GpuiInputActivity.java` 315 行，含私有 `InputProxy extends EditText` 实现 `setComposingText`/`commitText`/`deleteSurroundingTextInCodePoints` → `nativeIme` JNI 多阶段 IME 桥与 `gpuiA11yHost`）→ `GpuiActivity` → **`android.app.NativeActivity`**。宿主用 `android-activity` 的 `#[no_mangle] fn android_main(app: android_activity::AndroidApp)` 入口（edition 2024 须写 `#[unsafe(no_mangle)]`）：先 `android_logger::init_once`、`gpui_mobile::android::jni::install_panic_hook()`、`jni::init_platform(&app)`、`jni::shared_platform()`，再 `Application::with_platform(shared.into_rc()).run(|cx| ...)`；`run` 闭包延迟到 `MainEvent::InitWindow`（surface 就绪）才执行，事件循环在 native 栈上阻塞运行。Java 源文件需挂入 Gradle `sourceSets`（`src/android/java` 核心目录 + 所选插件目录）。默认 features 开启 30 个插件（含 `webview`），部分插件有 `Err("not supported")` 或注释 TODO 桩；上游 CI 无设备测试、clippy 带 `|| true`，README 标 `x86_64 ⚠️ Untested`。
     - **鸿蒙**：`EntryAbility.ets` 继承 `@ohos-rs/ability` 的 `NativeAbility`（声明 `moduleName` 与 `bridgePlugins`），`pages/Index.ets` 内挂 `DefaultXComponent({ moduleName })`。Rust 侧入口为 `#[openharmony_ability_derive::ability] fn openharmony_app(app: OpenHarmonyApp)`（宏生成供 `NativeAbility` 调用的 `init` NAPI 导出），内部 `app.register_plugin(...)` 注册桥插件、`Application::with_platform(gpui_ohos::current_platform(app, false))`、`cx.open_window(...)` 并持有 `ApplicationHandle`。上游构建脚本用 `ohrs build` 拷 `.so` 与 `libc++_shared.so` 到 `entry/libs/arm64-v8a`，再 `ohpm install --all` + 配置 `signingConfigs` 跑 `hvigorw assembleHap`。
     - **鸿蒙权限与平台注意点（上游 README 明写）**：剪贴板读要求 `ohos.permission.READ_PASTEBOARD` + **ACL 授权签名 Profile** + 运行时权限，拒绝时不回退伪造缓存；`persist_file_access: true` 需 `FILE_ACCESS_PERSIST`；`musl` `dlopen` 立即解析未定义符号，`api-26` tier 对应 `compatibleSdkVersion: "26.0.0"` 字符串；IME 无自动纠错/首字母大写/建议控制，部分输入法下 `ime-consume-key-events` 会吞 Enter（须关闭）；上游修复过华为 Maleoon GPU `VK_EXT_robustness2` 兼容（提交 `#30`）；`OhosDispatcher` 默认 2–8 worker、硬上限 64 worker，内部用 `smol 2` 执行器。
     - 许可证：两个后端均可显式选用 **Apache-2.0** 或 MIT/Apache-2.0 分支，与本仓 `MIT OR Apache-2.0` 兼容。
4. **可复用基础设施与文档库事实（与 v1 相同，结论不变）**：
   - `qaqh-llm` 不依赖 `qaqh-core`/`qaqh-engine`，只依赖 `qaqh-config-schema` 与 `qaqh-tool-core`（后者依赖纯类型 `qaqh-protocol`，禁 `tokio`/HTTP）。消息 IR 在 `qaqh_tool_core::model`（`qaqh-llm/src/lib.rs#L79-L88` 公开 re-export `Message`/`ContentPart`/`ToolCall`/`ToolSpec` 等）。`qaqh-llm` 把 reqwest `"rustls"` 改 `"rustls-no-provider"`（`reqwest 0.13.6` 源码已核实）即可按 target 拆 `rustls` provider；`tls_certs_only` 在 `rustls-no-provider` 下可用；`rustls-platform-verifier` 的 `others.rs` 在 OHOS 无 `/etc/ssl/certs` 风险需用 `webpki-root-certs` 规避。
   - 文档库最新 stable（2026-12-31 核实）：`lopdf 0.48.0`（`extract_text_with_limit` 防解压炸弹）、`hayro 0.10.0`（纯 Rust `#![forbid(unsafe_code)]` `render_pdf`）、`zip 9.10.1`、`quick-xml 0.43.0`、`calamine 0.41.0`（`zip ^9.1` 与 `9.10.1` 合一）、`rusqlite 0.44.0`（`bundled`）。`pdf-extract`（拖 `lopdf ^0.42`）、`docx-rs`（拖 `zip ^8.6`/`quick-xml ^0.41`）、`docx 1.1.2`（2020 老包）均已否。
5. **版本与工具链事实**：
   - Android `libs.versions.toml` 现有 `material3 = "1.5.0-rc01"` 和 `jankStats = "1.0.0-beta02"`（对应 `1.5.0` stable 与 `1.0.0` stable 均已发布）；Maven `<release>` 指针与 crates.io `max_version`/`newest_version` 会指向 alpha/beta/rc/dev 版本，必须按 §J 算法取正式稳定版。
   - 根 `rust-toolchain.toml` 锁 `nightly-2026-12-02`（ADR-0061 及其修订允许 `qaqh-llm`/`qaqh-protocol` 的 `portable_simd`）；`mobile/` 继承根工具链，且 Cargo 在 `mobile/` 下运行**不读** `core/.cargo/config.toml`。
   - 本机 CLT `26.0.1.470`（`releaseType: release`，HarmonyOS SDK `26.0.1 Release` API 26，`platformVersion: 26.0.1`）；hvigor 错误码 `00303315`/`00303027` 要求 API ≥ 26 时 `modelVersion` 在 `hvigor-config.json5` 与 `oh-package.json5` 一致且 `>= "6.0.0"`、SDK 版本写字符串。ArkTS 桥接代码若调用系统 API，禁用 `@deprecated` 接口（如 `picker.PhotoViewPicker`/`PhotoSelectOptions` 自 API 12 起废弃，须用 `photoAccessHelper`）。
   - 关联 ADR 状态：`0042` 文件头 `已采纳 · 部分实施`；`0039` 文件头 `已采纳并实施`；`0048` `已采纳 · 已实施 · 永久废除`；`0061` `已采纳并实施`（含修订）；`0046` 文件头/索引存在滞后但“无 WebView 原生可视化”原则明确；`0092` `已实施`；`0093` `已实施`；`0105` `提议中（未实施）`。

---

## 2. 决策

以下条款为祈使句约束；除明确标注已完成落账的 ADR/文档工作外，全部**未实施**，按第 5 节落地清单验收。

### A. 品牌、包名与首期产品边界（保留不变）

1. **统一品牌显示名为 `QAQHarness`**：鸿蒙 `string.json` 的 `app_name`、`EntryAbility_label`（引用 `$string:app_name`）、Android `strings.xml` 的 `app_name`、窗口标题/关于文案中的 `QaqhHarmony` 与 `QAQ-Harness` 统一改为 `QAQHarness`；鸿蒙 `AppScope/app.json5` 的 `vendor: "example"` 改为 `QAQHarness`（所有者指定正式厂商名时再换）。`bundleName` 改 **`io.qaqharness.ohos`**。
2. **Android 全新包名身份**：`applicationId` 与 `namespace` 均设为 **`io.qaqharness.android`**，Kotlin/Java 源码目录迁到 `io/qaqharness/android/`，物理删除旧 `com/qaqh/harness` 包源与 `com.qaqh.harness` 配置。**禁止**写从旧包名导入数据库/凭据的数据迁移兼容层。注意：`gpui-mobile` 自带 Java 辅助类的包名为 `dev.gpui.mobile.*`（第三方库包名，非应用包名），允许保留在其原包下或 vendor 副本中原样保留，但应用自身的 Activity 子类、桥接类与 `R`/`BuildConfig` 必须在 `io.qaqharness.android` 下，并在 `AndroidManifest.xml` 写全限定类名（或相对 `.MainActivity`）与正确的 `android.app.lib_name`。
3. **首期本机自治、独立产品**：大脑在 `qaqh-mobile-core`（手机本进程），**不开任何 TCP/HTTP/WebSocket/QUIC/UDP 监听端口，不连 PC daemon，不依赖 `qaqh-client` 做远端会话连接**。
4. **Shell / 任意子进程执行排除出首期**：不注册 `shell`/`bash`/`sh`/`exec` 工具，不写返回“未实现”的假壳工具；文件操作仅经受控文档/文件沙箱 API。未来 shell 或电脑协同须另立专项 ADR。

### B. 目录拓扑、第 6 个 Cargo workspace 与并发所有权划分

5. **在 `mobile/Cargo.toml` 建第 6 个 Cargo workspace**：`resolver = "2"`，`[workspace.package]` 设 `version = "27.18.0"`、`edition = "2024"`、`license = "MIT OR Apache-2.0"`；提交 `mobile/Cargo.lock`。**不建** `mobile/rust-toolchain.toml`，继承根 `rust-toolchain.toml`（`nightly-2026-12-02`）。在 `mobile/.cargo/config.toml` 显式设 `[env] RUST_TEST_THREADS = "1"`（防 crypto provider/全局环境变量测试竞态，弥补不读 `core/.cargo/config.toml`）。
6. **目标 crate 拓扑（4 个真实职责 crate，取消 v1 的逐方法 NAPI/UniFFI 桥 crate）**：

   | 路径 | crate 名（均 `version.workspace = true`） | 职责与硬边界 | 落地顺序 |
   |---|---|---|---|
   | `mobile/crates/qaqh-mobile-core` | `qaqh-mobile-core` | M2 本机大脑：会话循环、文档管道、自实现工具运行时与 R0–R3 审批状态机、SQLite/Blob 存储、`qaqh-llm` 网关、`PlatformBridge` trait、平台无关强类型视图模型与富文本块 AST。**严禁**依赖 `gpui`/`gpui-mobile`/`gpui-ohos`、`qaqh-core`/`qaqh-engine`/`qaqh-sandbox`/`qaqh-tools`/`qaqh-ffi`/`qaqh-client`、任何 `napi*`/`uniffi*` 宏；Windows 宿主 `cargo test -p qaqh-mobile-core` 直接全量可测 | Phase 0 首批创建 |
   | `mobile/crates/qaqh-mobile-ui-gpui` | `qaqh-mobile-ui-gpui` | **两端共享的 GPUI 视图层**：只用 `gpui` 公共 API 画会话列表、消息流、输入区、审批卡、文档库与工具卡；依赖 `gpui = "=0.3.0"` + `qaqh-mobile-core`。**严禁**依赖 `gpui-mobile`（`gpui_mobile`）或 `gpui-ohos`（`gpui_ohos`）crate，**严禁**直接调它们各自的平台插件 `packages`；不默认依赖桌面 `gpui-component` 全库 | Phase 0 首批创建 |
   | `mobile/crates/qaqh-mobile-android` | `qaqh-mobile-android` | Android GPUI 宿主与平台桥（`crate-type = ["cdylib", "rlib"]`）：`android_main`、GPUI `Application` 启动、Android 版 `PlatformBridge`（JNI `0.22` 调 Kotlin/Java 系统桥类）；内链 `qaqh-mobile-core` + `qaqh-mobile-ui-gpui` + 锁 SHA 的 `gpui-mobile`。`android_main` 与 JNI 边界按 target 条件编译，非导出纯桥逻辑在宿主可 `cargo check`/单测，**严禁整 crate `#![cfg]` 空壳** | Phase 0 首批创建（**先行铺开**） |
   | `mobile/crates/qaqh-mobile-ohos` | `qaqh-mobile-ohos` | HarmonyOS GPUI 宿主与平台桥（`crate-type = ["cdylib", "rlib"]`）：`#[openharmony_ability_derive::ability]` 入口、GPUI `Application` 启动、OHOS 版 `PlatformBridge`（统一用 `napi-ohos` 桥到 ArkTS 纯函数模块）；内链 `qaqh-mobile-core` + `qaqh-mobile-ui-gpui` + 锁 SHA 的 `gpui-ohos`（**关 `fast`**） | **在 `qaqh-mobile-ohos` 有真实代码落地的那同一 PR 才建目录并加入 workspace `members`**（Owner 上游适配完成后，由 Owner 或 Owner 授权的会话执行；禁止预建空壳 crate 或提前加进 `members`） |

7. **跨 workspace 基础设施依赖（路径依赖 + 版本锁步）**：在 `mobile/Cargo.toml` 声明：
   `qaqh-llm = { path = "../core/crates/qaqh-llm" }`、`qaqh-config-schema = { path = "../core/crates/qaqh-config-schema" }`、`qaqh-tool-core = { path = "../core/crates/qaqh-tool-core" }`。
   三者均为纯基础设施，模型消息 IR 用 `qaqh_tool_core::model`（与 `qaqh-llm` 同源）；本地 UI/会话领域 DTO 在 `qaqh-mobile-core` 自定义（无版本后缀、无 `serde(alias)`），不把桌面守护进程 13 域 `ControlRequest` 当本地接口。
8. **并发写安全与文件所有权分区（所有者与代理并行期间必须遵守）**：
   - **Owner（所有者本人）负责域**：上游 `ohos-rs/gpui-ohos` 的适配与上游 PR；以及鸿蒙侧为对接该上游而创建/修改的 `mobile/crates/qaqh-mobile-ohos`（待其落地时）与鸿蒙 `PlatformBridge` ArkTS 侧对接文件（Owner 在本仓工作期间自行指定或知会路径）。代理**未经 Owner 明确指派不得改动 Owner 正在修改的鸿蒙宿主适配文件**。
   - **代理 / 后续实现会话负责域（Android 先行线）**：`mobile/crates/qaqh-mobile-core`、`mobile/crates/qaqh-mobile-ui-gpui`、`mobile/crates/qaqh-mobile-android`、`mobile/android` 的 GPUI 改造、`mobile/Cargo.toml`（仅由代理在添加自己负责的新 crate 时修改 `members`；Owner 加 `qaqh-mobile-ohos` 时各自按 git 合并规则追加一行，禁止重排/覆盖对方条目）、`core/crates/qaqh-llm` 的 TLS 分治改造、`scripts/bump-version.py` 与 `justfile` 的 6-workspace 扩展、CI 的 Android/Rust 部分。
   - **共享边界契约解耦**：两侧只通过 `qaqh-mobile-core` 的 `api` / `PlatformBridge` 类型与 `qaqh-mobile-ui-gpui` 公开的**统一根视图构造函数 / 根组件类型**（纯 `gpui 0.3.0` 类型）对接。Owner 适配上游期间 Android 全速推进，互不阻塞。任何一方动共享 crate 公共接口前先 `git fetch`、查冲突、保持向后兼容式的小步内部演进（同一窗口删旧签名、同 PR 更新全部调用点，不留 `legacy_*` 双签名）。
9. **版本治理与旧代码清理门禁**：
   - `scripts/bump-version.py` 的 `MANIFESTS` 按依赖顺序追加 `(ROOT / "mobile" / "Cargo.toml", "[workspace.package]")`、`LOCK_DIRS` 追加 `"mobile"`，并同步把 `versionName`（semver 字符串）与 `versionCode`（`major*10000 + minor*100 + patch`，fail-closed 校验 `minor<100`、`patch<100`）写入鸿蒙 `AppScope/app.json5` 与 Android `build.gradle.kts`/`libs.versions.toml`（消除 `1.0.0/1000000` 与手填 `4` 漂移）；`justfile:362-364` 与 `AGENTS.md` 版本段落改为 6 个 workspace。`mobile/Cargo.lock` 内所有本地 `qaqh-*` 包版本由 `verify_lockfiles` 强制等于目标版本。
   - 同一建 `mobile/Cargo.toml` 的 PR **物理删除 `mobile/harmony/smoke/napi-core`**（消除嵌套 Cargo 包错误与 `E:/` 死路径）。
   - **`core/crates/qaqh-ffi` 与旧 Android 代码的删除时机**：在 **Android 新 GPUI 链路 CI 跑绿（宿主 Rust 测试 + cargo-ndk 交叉编译 + Android assembleDebug + 核心桥测试）的同一 PR**，物理删除 `core/crates/qaqh-ffi`、从 `core/Cargo.toml` `members` 移除它、物理删除旧 `com.qaqh.harness` 包源与 `CoreClient.kt` 妥协壳。不在 Android 新链路未验收前提前删 `qaqh-ffi` 把仓库留在半坏状态，也不允许验收后留着双栈。
   - **鸿蒙旧代码清理**：旧 `com.qaqh.harmony` 壳在鸿蒙 GPUI 宿主未就位前维持不阻塞 Android（它今天本就因 V2 删除而无法连后端）；在鸿蒙 GPUI 宿主验收 PR 中**物理删除** `core/crates/qaqh-harmony-napi`（连同 `core/Cargo.toml` `exclude` 注释段）、鸿蒙 `commons/protocol` 的 V2 `wire/*`、旧 `commons/client` HTTP/租约/SSE 代码、旧 `AppModel` 传输/抢席/轮询逻辑、被 GPUI 替代的 ArkUI 业务页面/View 组件（`view/` 下旧业务视图、`SettingsTab` 旧 V2 配置页等）及全部 V2 `.test.ets` 测试。同一 PR 撤掉 `scripts/hard-standard-static.sh` 三处豁免并把 `mobile/crates` 纳入 HS Rust 静态检查。
   - **并发清理尊重原则**：若工作区已有 Owner 或并发会话物理删除旧 `mobile/android` / `mobile/harmony` 下的 V2/Compose 旧壳文件（包括本 ADR 前文点名待删的旧脚本、测试或旧文档），**视为已执行删除，严禁用 `git restore`/`git checkout` 或重写方式恢复它们**。本 ADR 中涉及旧 `mobile/` 文件“删除”的清单项一律以“目标路径在最终提交树中零残留、Cargo/HS/CI 无悬空引用”为验收标准，已被并发删除即视为满足；代理只需负责清理 `core/Cargo.toml` 引用与静态脚本豁免等配置残留（动 `core/` 前先 `git fetch` 并核对并发改动）。

### C. 渲染前端统一决策：GPUI（取代 v1 首期 ArkUI/Compose 业务 UI 决策）

10. **移动端业务渲染前端统一为 GPUI**：
    - 鸿蒙业务 UI 不再新写 ArkUI 业务页面（ArkTS 仅保留宿主 `NativeAbility` / `DefaultXComponent` 壳与 `PlatformBridge` 纯函数系统桥模块）；Android 业务 UI 不再用 Compose 写业务页面（Kotlin/Java 仅保留 `GpuiInputActivity` 宿主、启动/Intent 接收与 `PlatformBridge` 系统桥类）。
    - 两端共享同一套写在 `qaqh-mobile-ui-gpui` 里的 Rust GPUI 视图代码。`qaqh-mobile-ui-gpui` 通过 `qaqh-mobile-core` 的同进程纯 Rust 接口获取视图模型/事件流并提交用户命令（无跨语言序列化）。
    - GPUI 为 Rust GPU 原生自绘渲染、零 HTML iframe，**完全符合 ADR-0046（无 WebView 原生可视化）的方向**；严禁开启 `gpui-mobile` 的 `webview` feature，严禁用 WebView 画 Markdown/工具卡/正文。
11. **`gpui` 核心版本强一致（防 `gpui-pre` 类型分裂）**：
    - 所有 crate 对 GPUI 核心的依赖统一写 `gpui = { version = "=0.3.0", default-features = false }`（与桌面 `gpui-kit 1.2.0` 和两平台后端 git `main` 完全同源）。
    - **机器门禁（CI 必跑）**：解析 `mobile/Cargo.lock`：
      1. 包名为 `gpui` 的包**只能存在一个版本 `0.3.0` 且 `source` 为 crates.io registry**；
      2. 包名为 **`gpui-pre` 的包在 `mobile/Cargo.lock` 中计数必须为 0**（直接阻断 `longbridge` 分叉和 crates.io 旧 `gpui-ohos beta.3` 偷渡 `gpui-pre`）；
      3. `gpui-mobile` 与 `gpui-ohos` 的 `source` 必须是指定 git 仓库的精确 commit（**禁止 registry source**）；
      4. `wgpu` 在 `mobile/Cargo.lock` 中只有一个主版本 `31.x`（当前基线 `31.0.1`）。
12. **GPUI 平台后端依赖精确规则（git SHA 锁，禁浮动分支）**：
    - **Android**：`gpui-mobile = { package = "gpui-mobile", git = "https://github.com/itsbalamurali/gpui-mobile", rev = "<40位commit SHA>", default-features = false }`。初始审计基线 SHA = **`311927178ddaf611a997b2f0db39483d9f093350`**（Phase 0 可采用经核实的更新上游 commit，但必须在同 PR 核验其 `Cargo.toml` 仍为 `gpui = "=0.3.0"`、`wgpu` 仍为 `31.x` 并跑通测试）。**`default-features = false` 初期不开启任何 `packages` 插件 feature**（所有系统能力走我们自己的 `PlatformBridge`），尤其**永久禁止 `webview` feature**；日后若确有插件复用价值，只能逐个开 feature 并在同 PR 配置对应 Java 源集与权限测试。
    - **鸿蒙**：`gpui-ohos = { git = "<上游仓库或 Owner 指定 fork URL>", rev = "<Owner 上游适配完成后的 40 位 commit SHA>", default-features = false, features = ["api-26"] }`。**禁止 `fast` feature**（避免 `gpui-fast 0.1.23` 与桌面 `0.1.25` 错位）。`rev` 只写完整 40 位 commit SHA，禁止 `branch = "main"` 或 tag 浮动引用；优先使用已合入上游 `ohos-rs/gpui-ohos` 的 commit SHA，Owner 适配期间允许临时使用 Owner 指定 fork 的固定 commit SHA 并记录回收条件（见 §J）。
    - 允许把锁定的上游源码 **fork 到本组织仓库或 vendor 固定快照**以便打补丁与 CI 缓存，但一旦 vendor/fork 须在 `mobile/` 或 ADR 登记上游 URL、基准 commit SHA 与本地改动清单，上游修复合并后及时回收本地补丁（不养私有永久分叉）。
13. **共享 GPUI 视图层编写规范（跨 Android + 鸿蒙双端可编译、可触摸）**：
    - `qaqh-mobile-ui-gpui` 只使用 `gpui 0.3.0` 公共元素与状态 API 自绘轻量移动组件（按钮、列表、卡片、输入交互绑定、标签页/抽屉等），**不 import** `gpui_mobile::components` 或 `gpui_mobile::packages`（否则鸿蒙编译不过）。桌面 `gpui-component` 默认**不引入**（16.5 万行、移动 target 未验证、桌面交互范式）；仅当某特定子组件（如 diff/Markdown 块）被证明可双端交叉编译且触摸可用时，才经专项小 ADR/清单逐个按需引入。
    - **平台无关数据流**：视图从 `qaqh-mobile-core` 读取强类型视图模型（列表项、消息块、工具卡、审批卡、`RichBlock` 富文本块 AST），通过回调闭包向 `qaqh-mobile-core` 发送命令（`send_prompt`、`cancel_turn`、`respond_approval`、`import_document` 等）；视图自身只保留纯视觉临时状态（滚动位置、展开折叠态），**业务事实只以 core 快照 + `seq` 为唯一真相源**，禁止在 GPUI `Entity` 里另存一份业务真值形成双份状态机。
    - **触摸与无障碍设计准则**：吸收 `desktop/docs/DESIGN-LAW.md` 的 icon-first、语义色 token（禁裸 hex/rgb）、4px 网格与字层级原则，但不照搬桌面 8 行侧栏等桌面密度规则；移动端保证最小触控热区（≥44–48 逻辑像素）、处理状态栏/导航栏安全区 inset（safe area insets）、深浅色跟随系统、横竖屏/平板/折叠屏断点自适应；关键交互元素设置 `id` + `role` + `aria_label` 等 GPUI 无障碍属性以接通两端 `accesskit`。
    - **文字与富文本**：两端文字排版栈不同（Android 走 `gpui_wgpu` CosmicText、鸿蒙走 `gpui-ohos` `FontCatalog`/自研 `text_system.rs`），视图不得写死依赖特定字宽行高的容器像素高，统一由 GPUI 布局测量。`RichBlock` 块 AST 用 GPUI 文本样式/`div` 组合渲染段落、标题、列表、代码块（支持一键复制代码）与简单表格；大图走 core 的 Blob 引用与有界像素解码。
14. **启动与事件循环纪律（两端宿主共同遵守）**：
    - `qaqh-mobile-core` 使用进程内独立的 **tokio multi-thread runtime**（worker 数按移动设备收敛配置，如 2–4 worker 而非盲目等于 CPU 核数，并设置有界队列），GPUI `Application::run` 跑在平台原生 UI 事件循环上；**禁止在 GPUI UI 线程里 `block_on` 等待 tokio 任务或做 PDF 解析/网络请求/大文件 IO**。
    - core → GPUI 更新走 GPUI 的 foreground executor / `App` 更新句柄投递（具体 API 在实现时按 `gpui 0.3.0` `App`/`AsyncApp` 源码核对），且合帧遵循 16–33ms 预算；core 收到 UI 事件立即异步派发回 tokio 处理，不阻塞 UI 帧。
    - 注意 `gpui-ohos` 自带 `smol`/`OhosDispatcher`（2–8 基础 worker、硬上限 64）与 tokio 叠加，CI/Spike 必须实测线程总数与 RSS（目标基线与压顶阈值在 Phase 0–1 实测记录）。

### D. 平台宿主与 `PlatformBridge` 桥接规范

15. **Android 宿主规范（`qaqh-mobile-android` + `mobile/android`）**：
    - 依赖：`android-activity = { version = "0.6.1", features = ["native-activity"] }`（与 `gpui-mobile` 一致）、`jni`（版本与 `gpui-mobile` 的 **`0.22`** 对齐，禁拖两个 `jni` 版本进 `Cargo.lock`）、`android_logger = "0.15"`（仅 `target_os = "android"`）。`Cargo.lock` 中禁止出现来自业务胶水抄来的第二套 `reqwest`（尤其禁止抄 `gpui-mobile` example 的 `reqwest 0.12.15`）。
    - Rust 入口按上游已验证模式实现（edition 2024 写法）：
      - `#[unsafe(no_mangle)] fn android_main(app: android_activity::AndroidApp)`；
      - 顺序执行：`android_logger::init_once` → `gpui_mobile::android::jni::install_panic_hook()` → 初始化 `qaqh-mobile-core` 的 tokio runtime 与 core 实例 → `jni::init_platform(&app)` → `jni::shared_platform()`（`None` 时记日志并显式失败退出，不 unwrap 静默 panic）→ `Application::with_platform(shared.into_rc()).run(|cx| { ... 创建 `qaqh-mobile-ui-gpui` 根视图 ... })`。
      - 所有开窗逻辑只在 `Application::run` 闭包（已延迟到 `InitWindow` 后）执行；处理 Activity 销毁/surface 重建与 core 会话生命周期解耦（Activity 销毁不杀 core 正在跑的回合，回前台重新绑定视图快照）。
    - Activity 与 Java 源集：
      - 应用主 Activity 用薄类继承 `GpuiInputActivity`（如 `io.qaqharness.android.MainActivity : GpuiInputActivity()`；仅当确有 SplashScreen 需要且补齐其依赖时才用 `GpuiActivity`），放在 `AndroidManifest.xml` 主 `LAUNCHER` 声明并配 `android.app.lib_name` 指向我们的 cdylib 名（构建脚本固定 `lib.name`，例如 `qaqh_mobile_android` → `libqaqh_mobile_android.so`）。
      - **Java 源文件不手写 cargo git checkout 绝对路径**：用一个可重复脚本（在构建/CI 前置步骤执行）通过 `cargo metadata --format-version 1` 解析 `gpui-mobile` 包的 `manifest_dir`，把当前启用 feature 所需的 `src/android/java`（及若未来显式开插件 feature 时的对应 `src/packages/<name>/java`）拷到固定生成目录（如 `mobile/android/app/build/generated/gpuiJava/src`）并挂入 `sourceSets`；CI 校验生成目录与锁定 commit 的源文件哈希一致。未启用插件的 Java 源文件一律不拷入。
    - `PlatformBridge` 的 Android 实现：用 `jni 0.22` 直接调用我们位于 `io.qaqharness.android.bridge` 下的**纯系统功能 Kotlin/Java 类**（SAF `ACTION_OPEN_DOCUMENT`/`ACTION_CREATE_DOCUMENT` 或系统 Photo Picker、Keystore 加解密、运行时权限状态查询/触发系统权限请求、系统分享 `ACTION_SEND`、通知发布与点击回调、剪贴板读写、系统 `Intent` 白名单打开 URL/App）。Rust 侧持有 `GlobalRef` 引用并正确处理 `JNIEnv` 线程附加/分离；从 Rust 后台线程调 Java 时经 `JavaVM` attach，回调回 Rust 时走线程安全 channel 转入 tokio，**严禁把 JNI 调用绑到 GPUI 窗口是否存在之上**（窗口销毁后核心文档任务仍可完成 IO）。
16. **鸿蒙宿主规范（`qaqh-mobile-ohos` + `mobile/harmony`，Owner 上游适配后落地）**：
    - **NAPI 绑定单源**：`qaqh-mobile-ohos` 的 NAPI 导出宏**统一使用 `napi-ohos = "=1.2.0"`、`napi-derive-ohos = "=1.2.0"`**（与 `gpui-ohos` 完全同源；`1.2.0` 是 crates.io 最新 stable，不含 rc/beta），**严禁在该 crate 或同一 `.so` 中引入上游 `napi 3.18.0`/`napi-derive` 宏**。`napi-ohos` 只限 `napi4`/`napi8` 基线（`default-features = false, features = ["napi8", "async", "error_anyhow"]`，本机头文件 `NAPI_VERSION 8`），禁 `compat-mode`/`full`/`napi9`/`napi10`。
    - Rust 入口按上游已验证模式：`#[openharmony_ability_derive::ability]`（来自 `openharmony-ability-derive`，版本与 Owner 交接的 `openharmony-ability` 精确锁一致）标注 `fn openharmony_app(app: OpenHarmonyApp)`：初始化 hilog/日志 → 构造 core 的 tokio runtime 与 `PlatformBridge`（ArkTS 桥函数表）→ 注册 GPUI 必需的桥插件 → `Application::with_platform(gpui_ohos::current_platform(app, false))` → `application.run(|cx| { cx.open_window(... qa_mobile_ui_gpui 根视图 ...) })` 并妥善持有 `ApplicationHandle`（`thread_local!` 在 clippy `missing_const_for_thread_local` 下的写法参照上游 `#[allow(..., reason = ...)]` 实测通过 `CARGO_BUILD_WARNINGS=deny`）。`features = ["api-26"]`（关 `fast`）。
    - ArkTS 壳（`mobile/harmony/app`）：`bundleName` = `io.qaqharness.ohos`、`modelVersion` 两文件一致 `>= "6.0.0"`（按 `api-26` tier 配 `compatibleSdkVersion`/`targetSdkVersion` 字符串，与 Owner 上游适配实测值一致，如 `"26.0.0"` 或 CLT 实测兼容值）；`EntryAbility.ets` 继承 `NativeAbility`，`pages/Index.ets` 仅渲染 `DefaultXComponent`（及确有必要时系统安全覆盖层）。**不再保留业务 ArkUI 页面**。`entry/libs/<abi>/` 配齐 `libqaqh_mobile_ohos.so`（lib 名按 crate `[lib] name` 固定）与 `libc++_shared.so`，并保证真机签名/`.codesign` 加载通过（采用 Owner 上游适配验证过的构建脚本，禁止写死 `E:\` 或个人路径）。
    - `PlatformBridge` 的 OHOS 实现：用 `napi-ohos` 的 `ThreadSafeFunction`/函数引用表在启动时注册一组 **ArkTS 纯系统功能模块**（如 `src/main/ets/bridge/PickerBridge.ets`、`StorageBridge.ets`、`NotifyBridge.ets`、`PermissionBridge.ets`，普通工具模块而非 `@Component` 页面），封装鸿蒙系统 Picker（文件用非废弃 `picker.DocumentViewPicker(context)`、图片用 `@ohos.file.photoAccessHelper`）、Asset Store（API Key 存储）、通知/Live View（API 21+ `ContinuousTaskRequest` 长任务接口）、Want/系统分享等。**所有系统桥方法必须在结果回传前考虑 Ability 生命周期**：若桥对象随 Ability 重建失效，通过稳定模块级 bridge registry + 代次校验重绑，杜绝悬空 NAPI 引用调用崩溃。
17. **Owner 上游适配 `gpui-ohos` 的范围边界与交接契约（并行协作不卡 Android）**：
    - **Owner 上游适配的目标方向（由 Owner 在上游掌握节奏）**：使 `gpui-ohos` 在本仓约束下可用且尽可能合入上游——包括但不限于：与 `gpui = =0.3.0`（关 `fast`）在本机 CLT `26.0.1` / API 26 Release SDK 下稳定构建；目标设备 `.so` 签名加载与 `compatibleSdkVersion` 匹配；中文输入法多阶段 IME 与 Enter 键行为；按需减少 `@ohos-rs/ability` 插件强耦合（若上游能支持精简插件集或发 `1.0.0` 正式 stable，优先上游解决）；消除本仓严格 clippy/警告门禁下的阻断告警。
    - **Owner 合入本仓前需提供的交接物（写入 ADR-0106 §J《GPUI 临时预发布锁表》/版本基线或 Phase 0/2 验收记录）**：
      1. `gpui-ohos` 的 git URL 与固定 **40 位 commit SHA**（优先已合入上游 `main` 的 commit；若为临时 fork commit，注明上游 PR 链接与回收条件）；
      2. 实测构建方式（`ohrs` 还是直接 cargo + NDK clang 脚本）与对应可移植仓库构建脚本（无个人绝对路径）；
      3. `openharmony-ability`、`openharmony-ability-derive`、`openharmony-ability-plugin-*` 与 ohpm `@ohos-rs/ability*` 的**精确版本清单**（标明哪些是 stable、哪些暂为 beta，以及 stable 后的升级触发点）；
      4. ArkTS 侧**最小必需插件清单**（哪些必须注册才能让 `OhosPlatform` 正常工作，哪些可不注册）与 `.so` 在真实设备上的加载验证结论；
      5. 验证结果：`qaqh-mobile-ohos` 链接 `qaqh-mobile-core` + `qaqh-mobile-ui-gpui` 后真机首屏渲染、中文 IME 输入和 R0 文档只读工具调用闭环通过。
    - **并行解耦承诺**：Owner 适配期间，代理不修改 Owner 指定的鸿蒙上游适配文件；`qaqh-mobile-ui-gpui` 在合入任何新组件时必须在双端类型层面只用 `gpui 0.3.0` 公共 API（Android CI 跑通宿主/交叉编译检查共享 crate，鸿蒙一旦入 workspace 后 CI 同样跑 OHOS `cargo check` 防平台漂移破坏共享视图）。

### E. 移动本机内核内部架构与文档处理（M2 大脑，保留 v1 决策）

18. **`qaqh-mobile-core` 分层（每文件 ≤1,000 行，禁止业务真值外溢到视图层）**：
    - `domain/`：本地会话、消息/内容块（复用 `qaqh_tool_core::model` 的 `Message`/`ContentPart`/`ToolCall` IR）、`DocumentAsset`、工具 schema 描述、权限/审批 DTO、`RichBlock` 富文本块 AST（标题/段落/行内样式/列表/代码块/表格/图片引用）与 `thiserror` 强类型错误。领域 DTO 无 `serde(alias)`、无 `legacy_*`、不含任何 GPUI 类型。
    - `session/`：单会话 Actor（tokio `mpsc` + 单任务顺序处理命令，状态串行化无锁竞态）；输入队列串行裁决，**无 Driver Seat（遵守 ADR-0048）**；支持创建/重命名/归档/删除/列表、尾窗快照与向上分页（`before_ord` + 单调 `epoch`，截断/编辑后游标失配显式返回 `StaleCursor` 由 UI 重拉）、发消息（文本 + 图片/文档引用）、取消回合（传播 `qaqh-llm` `CancellationToken`）、审批应答。对视图层暴露**快照 + `seq` 增量事件流**（`Reliable` 审批/终态不丢，`Replaceable` delta 按 16–33ms 合帧，重订阅走快照 + `since_seq` 对齐）。
    - `gateway/`：基于 `qaqh-llm` **公开导出项**（`lib.rs` `pub use` 面）构建模型流式调用（四协议、usage 记账、`ResponseLimits`、超时重试、`CancellationToken`），不引用私有模块路径以隔离 ADR-0105（`提议中（未实施）`）未来收口；BYOK 模型凭证由 `PlatformBridge` 从平台安全存储（Keystore / Asset Store）注入，**不引 `qaqh-auth`**（避免 `aws-lc` 与账号 OAuth 复杂度进入首期）。
    - `tools/`：静态类型安全注册表，泛型参数 `P: DeserializeOwned + schemars::JsonSchema` 产出模型 `ToolSpec`/`ToolDeclaration`；参数反序列化失败 Fail-Closed 返回结构化错误给模型修正；每工具独立超时/取消与最大输出预算，超限内容外置 Blob/沙箱文件句柄；系统副作用统一经注入的 `Arc<dyn PlatformBridge>` 异步执行。
    - `store/`：`rusqlite = { version = "=0.44.0", default-features = false, features = ["bundled"] }` + 沙箱内容寻址 Blob 目录（临时文件原子重命名 + sha256 校验）；`PRAGMA user_version` 显式事务迁移，禁 `migrate-on-read`；append-only 事件 + 定期快照物化，崩溃重启后把中断回合如实标为 `Failed/Cancelled`（不伪造 `Completed`）。
19. **文档处理管道（导入即沙箱化 + 精确库版本）**：
    - 用户经系统 Picker 选择文件后，`PlatformBridge` 在授权有效期内把内容流式拷入 App 沙箱 `documents/incoming/<uuid>.tmp`（边拷边算 `sha256`、强制单文件字节上限默认 100 MiB）后原子重命名并登记 `DocumentAsset`；模型与解析器**不直接拿外部 URI 做无界读写**，也不依赖手机端无效的 `authMode` 持久授权（`authMode` 仅 2-in-1 有效）。
    - **PDF 文本**：`lopdf = { version = "=0.48.0", default-features = false }`，用 `extract_text_with_limit` / `extract_text_chunks_with_limit`（设解压字节上限防压缩炸弹），按页分块由模型按需调用读取工具消费。
    - **PDF 页图**：`hayro = "=0.10.0"`（纯 Rust `render_pdf` → RGBA 图片，首期保留默认 `embed-fonts`/`embed-cmaps` 保证中文字体/CMap 正确，Phase 0 测中文样张与包体积后记录数据；不依赖 `pdfium` 或商业 IDE 闭源 PDF Kit）。扫描件无文本层时走页图交视觉模型理解（需所选模型支持视觉输入），首期不承诺本地 OCR。
    - **DOCX 读写**：`zip = { version = "=9.10.1", default-features = false, features = ["deflate"] }` + `quick-xml = { version = "=0.43.0", default-features = false }` 自研薄 OOXML（读段落/标题/列表/表格文本，写标准最小 OOXML 包；带解压字节上限与 XML 深度上限，`.docm` 宏一律不执行）。**不引** `docx-rs` / `docx` 1.1.2 / `pdf-extract`。
    - **表格/文本/图片**：`calamine = { version = "=0.41.0", default-features = false }` 按 sheet 分块转 Markdown 表（带行列上限）；UTF-8/BOM/常见编码文本有界读取；图片经 Picker 导入后在沙箱解码并限像素降采样。上下文预算按 `usage` 水位 + 历史摘要 + 文档分块引用重读管理，不静默丢用户最新指令。

### F. 移动权限模型与首期自实现工具集（保留 v1 决策，UI 无关）

20. **总原则**：Picker 优先、沙箱默认、最小 OS 权限声明、运行时权限逐项申请、内核统一 R0–R3 审批门。**不给手机提供桌面 `skip-permissions` 等价后门**；系统文件 Picker 权限模型与 UI 框架无关，无论 UI 是 GPUI 还是原生都必须经 `PlatformBridge` 调系统 Picker/Keystore。
21. **OS 权限声明最小化与废弃 API 禁令**：
    - **禁止申请**广泛存储权限（鸿蒙 `READ_WRITE_DOWNLOAD_DIRECTORY` 等受限 ACL 存储权限、Android `MANAGE_EXTERNAL_STORAGE`）。Android 文件用 SAF、图片用系统 Photo Picker；鸿蒙文件用 `picker.DocumentViewPicker(context)`（非空参构造）、图片用 `@ohos.file.photoAccessHelper` 的 `PhotoViewPicker`（**禁用** `@ohos.file.picker` 下 `@deprecated since 12` 的同名类，CI codelinter/文本规则双门禁）。
    - **剪贴板权限策略（GPUI 场景重点处理）**：系统 GPUI 文本编辑的复制/粘贴若触发 `gpui-ohos` 直接读剪贴板，会要求 `READ_PASTEBOARD` ACL（§1 背景已引上游 README）。规则：优先通过自有 `PlatformBridge` 提供显式用户触发的粘贴路径或在无 ACL 下不静默失败（UI 明确提示用户用系统粘贴手段）；若 Owner 上游适配或产品验收要求系统内原生文本框直接粘贴，须先在真机/真实 AGC 分发签名 Profile 上验证 `READ_PASTEBOARD` ACL 可获得，或将该风险写进上架检查单，**不得**在 CI 之外默许无权限粘贴必坏的状态悄悄上线。
    - **相机/后台任务克制**：拍照优先系统相机 Picker/Intent 免相机权限；后台任务仅用于系统允许的真实长任务（大文件导入导出等），鸿蒙用 API 21+ `startBackgroundRunning(context, ContinuousTaskRequest)` 与 API 26.0.1 `ProgressInfo`（禁旧字符串 `bgModes`），不滥用后台保活跑常驻模型循环。
22. **R0–R3 工具风险矩阵（Rust 内核强制，GPUI 视图只展示审批卡并回传决定）**：
    - **R0 只读无副作用**（文档解析/检索/计算/资产元数据）：自动执行，受超时与输出预算约束。
    - **R1 应用沙箱写入**（保存草稿/导出暂存文件）：首次审批卡，可按操作类型/具体资产授予 `Session` 范围；删除用户原始导入资产默认 `Once`。
    - **R2 跨边界导出与外部副作用**（Save Picker 导出、系统分享、白名单 scheme 拉起 App/URL、设提醒）：系统 Picker/系统确认闭环或单次审批（`Once`），禁止跨应用副作用 `Persistent` 静默放行。
    - **R3 敏感个人数据**（通讯录、日历等若后续纳入）：OS 运行时权限检查 + 每次审批卡（写明范围与理由），只给 `Once`；拒绝即返回明确拒绝错误，不返回空数据冒充成功。
    - **永久不实现/不声明权限**：任意 shell/exec、`SEND_SMS`、后台静默 `CALL_PHONE`、修改安全设置、读取他应用私有数据、读取通知内容（CI 扫描 Manifest/`module.json5` 强制校验无这些权限）。
    - 审批作用域语义对齐 `PermissionGrantScope::{Once, Session}` 与 ADR-0089“审批供给范围 = 授权生效范围”；若加生物识别确认，失败即拒绝或转显式人工确认，**严禁回退 `NoopAuthenticator` 直通**。

### G. 跨平台 TLS / 密码学与 HTTP 依赖收敛（局部修订 ADR-0039，防 GPUI 示例带脏 HTTP 栈）

23. **`qaqh-llm` TLS 分治（同 v1，提前到 Android Phase 0 实施）**：
    - 修改 `core/crates/qaqh-llm/Cargo.toml`：`reqwest`（`"0.13"`，当前解析最新 stable `0.13.6`）features 把 `"rustls"` 改为 **`"rustls-no-provider"`**（其余 `json`/`http2`/`gzip`/`query`/`stream` 不变），并显式声明 `rustls`（`default-features = false`）：
      - `cfg(not(target_env = "ohos"))`（Windows/macOS/Linux/Android 等）：`version = "=0.23.49"`, `features = ["aws_lc_rs", "logging", "std", "tls12"]`；
      - `cfg(target_env = "ohos")`：`version = "=0.23.49"`, `features = ["ring", "logging", "std", "tls12"]`（`ring` 锁 `=0.17.14`）。
    - 在 `qaqh-llm` 新增单点 `ensure_crypto_provider()`（非 ohos 装 aws-lc-rs、ohos 装 ring，幂等），并在 `secure_http_client()` 与**所有** `reqwest::Client` 构造点（含 `models_probe.rs` 与测试夹具）build 前调用；验收必须包含 `cargo test -p qaqh-llm` **单 crate 独立运行全绿**（不靠 workspace feature 统一掩盖未装 provider）。
24. **根证书与重定向**：
    - 移动端（Android 与 OHOS）统一 `reqwest::ClientBuilder::tls_certs_only(...)` 注入 **`webpki-root-certs = "=1.0.12"`** 公共根 + 平台附加受信根（Android 可合并系统 CA；OHOS 企业代理 CA 须用户在设置显式导入后追加）；集合为空则返回显式初始化错误（不 panic、不用空根）。非移动端 host 走默认平台根。
    - 所有平台统一 `redirect(reqwest::redirect::Policy::none())`（防跨域重定向泄露 `Authorization`）；**严禁** `danger_accept_invalid_certs(true)` / `danger_accept_invalid_hostnames(true)`（测试专用自签 CA 仅限 `#[cfg(test)]` 经 `tls_certs_only` 精确注入）。
25. **HTTP / TLS 单栈机器门禁（GPUI 生态特别容易抄脏示例）**：
    - CI 检查 `mobile/Cargo.lock` 与 `cargo tree`：
      - `mobile/Cargo.lock` 中 `reqwest` 只允许出现 `0.13.x` 一个版本（**禁止 `reqwest 0.12.x`**，专门防有人照抄 `gpui-mobile` example 的 `reqwest 0.12.15` 或引入别的 HTTP 封装拉旧版）；
      - `qaqh-mobile-core`/`qaqh-mobile-android`/`qaqh-mobile-ui-gpui` 的普通依赖图不出现 `gpui-kit-native-http` 等额外网络客户端（GPUI 若有 `HttpClient` 需求，用适配我们 `reqwest 0.13` 单实例的薄实现或首期不启用 GPUI 内置 HTTP 客户端）；
      - OHOS target `cargo tree` 中 `aws-lc-sys`、`aws-lc-rs`、`qaqh-auth`、`qaqh-core`、`qaqh-engine` 计数 = **0**；非 ohos target（host 与 Android）`ring` 在 `qaqh-llm` 链计数 = **0**。
    - ADR-0039 局部修订范围不变：仅将 ohos `ring` 豁免扩展到 `qaqh-llm` 并调整 §6 对 `mutil-ai(qaqh-gate)` reqwest `rustls` 固定落 aws-lc 的 ohos 适用；host 与 Android 保持 `aws-lc-rs` 唯一 provider。

### H. 桌面 ↔ 移动端未来互动边界（松口 ADR-0042，边界清晰）

26. **对 ADR-0042 的部分松口/部分取代（仅限移动端，桌面 RingingV3 主栈不动）**：
    - **松口 1**：移动端首期为本机自治独立产品，豁免 ADR-0042“移动端 = Rust `qaqh-client` 核心 + FFI 薄壳连远端 `qaqh-daemon`”与 roadmap `v4.8`“移动端原子切远端 `iroh` 会话”对本产品的适用；不连接 PC、不依赖 `qaqh-client` 远端栈。
    - **松口 2（进程内 UI↔内核接口形态）**：在 GPUI 架构下，UI 就是链接在同一进程同一地址空间的 Rust GPUI 视图（`qaqh-mobile-ui-gpui`），与 `qaqh-mobile-core` 走**纯 Rust 函数调用与 channel**，既无 socket 网络帧，连跨语言 NAPI/UniFFI 序列化都没有。保留 ADR-0042 铁律 7 的用户体验内核（权威快照尾窗、无重复分页游标、单调 `seq`、`Reliable`/`Replaceable` 分级、大内容 Blob 外置）。
    - **松口 3（未来跨设备互动允许轻量 QUIC 承载）**：未来设计桌面↔移动互动时，松口 ADR-0042“远端唯一传输只能是 `iroh` 默认重栈”的排他绑定，允许优先评估**轻量 `quinn`（原生 QUIC 最新 stable）直接承载 RingingV3 `postcard` 帧与移动精简域子集**（局域网直连免背公共 Relay 栈；公网 NAT 穿透另评 `iroh`）。届时另立专项 ADR 并 bump `PROTOCOL_REV`、使用明确 ALPN 与机器指纹严格同版校验。
27. **松口边界（不预授权的越界行为）**：即便所有者允许松口 ADR，以下事项若未来要做必须**另立 ADR 单独拍板**、本 ADR 不默认放行：重新引入 HTTP/HTTPS REST、SSE、WS 控制面或 `h3` 套娃；跨设备线上格式用 `serde_json`/`Value` 或 V2/V3 转换桥；明文免证书校验或自报 `client_id` 身份；为跨设备通讯开“宽松跳过未知字段”破坏严格同版 Fail-Closed。

### I. 旧 ADR 保留不动清单（显式不松口）

28. **以下旧 ADR 继续完全有效（显式不松口）**：
    - **ADR-0048**（`已采纳 · 已实施 · 永久废除（永不翻案）`）：Driver Seat 永不恢复，GPUI 视图中同样不得出现“抢占驾驶权”按钮或逻辑。
    - **ADR-0061**（`已采纳并实施`，含修订）：全仓根 `rust-toolchain.toml` 锁 `nightly-2026-12-02`，`mobile/` 继承。`rc == stable` 口径指依赖库与 SDK Release 稳定（GPUI 闭包例外见 §J），不指 `rustc` 切 stable（若要 `rustc` 切 stable，须先清除 `qaqh-llm`/`qaqh-protocol` 的 `portable_simd` 并另修 ADR-0061）。
    - **ADR-0046**（无 WebView 原生可视化）：移动端 GPUI 自绘完全契合；禁止 `webview` feature 或任何 WebView 承载聊天正文/工具卡。
    - **ADR-0045 边界**：给模型的 `ToolSpec` 带 JSON Schema（`schemars` 生成），给 UI 展示的工具目录视图不强塞 schema，用途分离不冲突。
    - **ADR-0093**（`已实施`）：移动端 `check`/`test`/CI 传 `--locked`；发布构建脚本按 manifest 对齐 lock 但不得静默提交未经复核的 lock 漂移。

### J. 版本治理：`rc == stable` + 仅限 GPUI 平台闭包的受控例外

29. **总原则（两层分明）**：
    - **默认规则（适用于 99% 依赖：所有 `qaqh-mobile-core`/`qaqh-llm`/`qaqh-tool-core`/文档/存储/测试工具链依赖、Android Gradle/Kotlin/Java 依赖、ohpm/npm 依赖）**：严格执行 **`rc == stable`**——只用正式 Release 稳定版，严禁残留 `-rc`、`-beta`、`-alpha`、`-dev` 版本，严禁同号 stable 已发布却继续钉旧 rc/beta。
    - **GPUI 平台后端闭包受控例外（只限下列明确列出的包名集合，不得外溢）**：因 GPUI 移动端平台层尚处活跃工程期、crates.io 包分别为占名空壳或错配旧 `gpui-pre`，允许且仅允许以下例外：
      1. **`gpui` 核心本身不许例外**：必须是 crates.io 正式 stable **`gpui = "=0.3.0"`**（已正式 stable，与桌面同源），禁 git/分支依赖 `gpui`。
      2. **平台后端 crate（仅限 `gpui-mobile`（`itsbalamurali`）与 `gpui-ohos`）**：允许用 `git` + **完整 40 位 commit SHA（`rev`）**（或本仓 vendor/fork 固定路径），禁止浮动 `branch`；若 Owner 适配后上游发布了 `gpui-ohos` 的 crates.io 正式 stable 且锁 `gpui = "=0.3.0"`，优先切回 crates.io stable。同时禁止消费 crates.io 的 `gpui-mobile = "0.1.0"` 空壳与 `gpui-ohos = "0.0.1-beta.3"` 错配包。
      3. **鸿蒙 GPUI 宿主闭包内的 `napi-ohos` 家族**：因 `gpui-ohos` 绑定该家族，`qaqh-mobile-ohos` 闭包内允许且只能使用 `napi-ohos`/`napi-derive-ohos`/`napi-build-ohos` **`=1.2.0`**（它们本身已是 crates.io 最新 stable 正式版，无 beta），并禁上游 `napi` 混入同一 `.so`。
      4. **鸿蒙 `openharmony-ability` 上游家族（仅限 `gpui-ohos` 传递闭包或 `qaqh-mobile-ohos` 必需入口宏依赖）**：若 Owner 上游适配能推动发布 **`1.0.0` 正式 stable**，一律用正式 stable；若上游暂未发 stable，仅允许对**包名前缀为 `openharmony-ability`** 的 Rust crate 与 **`@ohos-rs/ability` / `@ohos-rs/ability-plugin-*`** ohpm 包使用精确版本（Cargo 写 `=1.0.0-beta.<N>`、ohpm 写精确 `"1.0.0-beta.<N>"` 不带 `^`/`~`，lockfile 锁定 integrity），并登记在 ADR 下方《GPUI 临时预发布锁表》中；`accesskit_ohos_pre` 若随上游必需，同样仅在此表登记具体版本。**退出条件**：上游发布对应正式 stable 后，必须在下一次依赖刷新中切回正式 stable 并从表中删除；Owner 上游适配若有临时 fork 改动，记录上游 PR 合并后切回上游仓库 commit 的条件。除本表明确登记的包外，CI **见到任何 `-beta`/`-rc`/`-alpha`/`-dev` 版本一律判红**。

    **GPUI 临时预发布锁表（初始为空，Owner/Phase 0 实测锁定后填入精确版本并附日期；严禁在此表外豁免任何 beta/rc）**

    | 包名（Rust crate 或 ohpm 包） | 精确锁定版本（带 `-beta` 等后缀时必填） | 来源（registry / git URL+SHA） | 上游 stable 替代条件与跟踪链接 | 登记日期 |
    |---|---|---|---|---|
    | （待 Phase 0 / Owner 上游适配交接时填写；目标是尽量为空或在上游发 `1.0.0` stable 后清空） | — | — | — | — |

30. **registry 最新稳定取值算法与 Android 依赖表（GPUI 纯原生视图后的调整）**：
    - **取值算法（CI 强制）**：Cargo 读 crates.io `crate.max_stable_version`（禁读 `max_version`/`newest_version`）；Maven/Google Maven 解析 `maven-metadata.xml` `<versions>` 全列表过滤 `alpha|beta|rc|dev|milestone|preview`（大小写不敏感）后取最高稳定版（禁读 `<release>`/`<latest>`，且校验 POM 可下载）；npm/ohpm 取 stable dist-tag（若非 stable 则遍历版本表取最高正式 semver）。直接依赖全部精确版本锁（Cargo 非 path/git 依赖用 `=x.y.z`，Gradle 用精确字符串不带 `+` 或动态区间，ohpm/npm 不带 `^`/`~`）。
    - **Android `libs.versions.toml` 在 GPUI 纯自绘方案下的清理**：
      - 既然业务 UI 全部由 GPUI 自绘（不画 Compose 业务页面），**删除不再使用的 Compose 依赖**：移除 `androidx.compose.*`、`compose-bom`、Kotlin `compose` 编译器插件（若项目中已无 Composable 代码）以及 `material3 = "1.5.0-rc01"` 这一行（**连同旧 `libs.versions.toml` 中遗留的预发布钉子一起物理删除**）；Roborazzi/Robolectric 若仅服务于 Compose View 截图/测试，随旧 Compose 代码物理删除并退出 CI（不再维护不再运行的测试依赖）；GPUI 画面的 UI 自动化改走 **`uiautomator` + GPUI `accesskit_android` 无障碍树**（配合真机/模拟器 `screencap` 冒烟截图存档）。
      - **仍需保留的薄桥/测试依赖**全部锁最新 stable（2026-12-31 已核实基线，Phase 0 由门禁脚本在线复核）：AGP **`9.5.3`**、Kotlin 插件（若剩余 Kotlin 源文件需要，对齐同一最新 stable）**`2.5.0`**、`androidx.core:core-ktx` **`1.20.0`**、`kotlinx-coroutines` **`1.11.0`**（拒绝 `1.12.0-rc01`）、`kotlinx-serialization-json` **`1.13.0`**（如桥数据编解码需要）、`lifecycle` **`2.11.1`**（若桥需要）、`jankstats` 若保留则 **`1.0.0`**（禁 `1.0.0-beta02`）；GPUI 宿主 Java 文件若 import `SplashScreen` 等 AndroidX 类，所补的 `androidx.core:core-splashscreen` 等依赖版本同样取最新 stable 精确版本写入 `libs.versions.toml` 并过门禁。
      - `applicationId = "io.qaqharness.android"`、`namespace = "io.qaqharness.android"`；`minSdk`/`targetSdk`/`compileSdk`/`ndkVersion` 在 Phase 0 结合已装 SDK、AGP `9.5.3`、`android-activity 0.6.1` 与 GPUI NativeActivity 要求实测锁定（当前 `minSdk = 36` 过窄需评估下调；`gpui-mobile` 声明支持最低 API 26，若产品定位主流机型可评估 `minSdk` 在官方测试覆盖范围内取值并记录真机矩阵）；交叉编译工具 **`cargo-ndk 4.1.2`**（`--locked` 安装）。CI 构建 release 时同时做 R8/ProGuard keep 规则校验与**真机 release 包 smoke**（防 `embedded-dex`/JNI 被混淆剥离）。
31. **鸿蒙桥代码的非废弃 API 与版本门禁**：
    - `modelVersion` 在 `hvigor-config.json5` 与工程根 `oh-package.json5` 保持一致字符串且 `>= "6.0.0"`；`compileSdkVersion`/`targetSdkVersion`/`compatibleSdkVersion` 字符串与 Owner 上游适配锁定的 `api-26` tier 匹配，严禁沿用 `'6.1.1(24)'` 混写。
    - ArkTS `PlatformBridge` 桥模块虽不是 UI 页面，仍**禁用任何 `@deprecated` API**：用 `codelinter`（版本对齐本机 CLT `6.0.240` stable，具体规则 ID Phase 0 实测写入配置）开启废弃 API 检查为 error，并用静态文本脚本兜底禁掉 `picker` 下的废弃 `PhotoViewPicker`/`PhotoSelectOptions`、`/ringing/v2`、`driverClaim`、`http.createHttp(`（业务/桥层 HTTP 直连，模型流量只能走 Rust `qaqh-llm`）。
    - 非机密构建配置（`modelVersion`、SDK 版本、`deviceTypes` 等）入库或提供可直接复制构建的受管模板（补全 fresh checkout 缺 `build-profile.json5` 的问题）；签名密钥库路径与密码走未入库本机文件或 CI Secret。
32. **CI 新鲜度与依赖卫生脚本 `scripts/check-mobile-deps-stable.py`**（Python 实现，PR CI + 每日定时 CI 运行）：
    - 读取 `mobile/Cargo.lock`、`mobile/Cargo.toml`、各 crate `Cargo.toml`（检查 `gpui-mobile` `default-features = false` 且未开 `webview`）、Android `libs.versions.toml`/`build.gradle.kts`、鸿蒙 `oh-package.json5` 等；
    - 执行三类断言：
      1. **GPUI 同源性断言**：`gpui` 唯一且 = crates.io `0.3.0`（并与 `desktop/Cargo.lock` 中的 `gpui` 版本一致，若桌面升 `gpui` 版本则显式升级同步）；`gpui-pre` 计数 = 0；`reqwest` 只有 `0.13.x`；`gpui-mobile`/`gpui-ohos` 必须来自精确 SHA 的 git source（非 registry 空壳/错配 beta 包）；OHOS NAPI 树中上游 `napi`（`cargo tree -i napi` 针对 `qaqh-mobile-ohos`）计数 = 0。
      2. **例外闭包与预发布断言**：检查版本号含预发布后缀或 git 依赖的包集合，必须全部落在第 29 条明确允许的 GPUI 例外包集合或 §J《GPUI 临时预发布锁表》里；表外任何 beta/rc/dev/浮动 git 分支依赖一律 exit 1。
      3. **非例外依赖最新 stable 断言**：所有其余受管直接依赖（Cargo 非 git/path 项、Maven、npm/ohpm）按第 30 条算法在线比对最新 `max_stable_version` / 最高 Maven stable，落后或 yanked 即 exit 1；关键库（`zip`/`quick-xml`/`lopdf`/`tokio`/`serde`/`rustls`）无双版本线。上游发新版导致红灯时，修复方式是升级依赖跑绿测试，**禁止往脚本里加“允许旧版”白名单绕过**。
33. **HS 静态门禁覆盖扩展**：删除旧 `qaqh-ffi`/`qaqh-harmony-napi` 豁免后，把 `mobile/crates` 纳入 `scripts/hard-standard-static.sh` 扫描范围（拦截 `legacy_`、`serde(alias`、driver seat 词、`unwrap`/`expect` 违规预算、超千行净增、`gpui-pre` 字样、`webview` 启用），并在 CI 增加“同一 `.so` 双 NAPI 宏家族检查”（`qaqh-mobile-ohos` 依赖树中 `cargo tree -i napi` 为 0 命中）。

---

## 3. 被否选项（含被本次所有者修订取代的方案，选项 + 为什么不选）

1. **v1 方案：首期业务 UI 分别写 ArkUI（鸿蒙）+ Compose（Android），再配每方法 NAPI / UniFFI 薄桥**：
   - 这是 v1 的原决策，本次被所有者明确拍板修订为 GPUI 统一渲染前端，理由与方向是：用 `gpui-ohos` + `gpui-mobile` 让两端业务视图用同一套 Rust GPUI 代码渲染，UI 事件同进程直调 Rust 内核，避免维护两套原生业务 UI 与逐方法跨语言接口层。v1 保留的内核纯 Rust 边界使切换只换视图与宿主层，不浪费 `qaqh-mobile-core`。
   - 因此也**不再创建** `qaqh-mobile-napi`（上游 `napi 3.18.0` 业务方法桥）和 `qaqh-mobile-ffi`（UniFFI `0.33.0`）这两个 crate（它们从未写代码，直接在未实施 ADR 中干净替换，零兼容壳残留）。
2. **使用 `longbridge/gpui-mobile`（`gpui-pre-mobile`）或 crates.io 上的 `gpui-mobile 0.1.0` / `gpui-ohos 0.0.1-beta.3`**：
   - `gpui-pre-mobile` 依赖独立 crate `gpui-pre` 与旧 `wgpu 30`，与桌面 `gpui 0.3.0` 不同源且自承 IME/生命周期未完成；crates.io `gpui-mobile 0.1.0` 是 0 依赖占名空壳；crates.io `gpui-ohos 0.0.1-beta.3` 依赖 `gpui-pre =0.3.12`。全部明确禁止并由 CI `gpui-pre` 零计数门禁拦截。
3. **选用 `gpui-android`（`gpui_android 0.9.5`）替代 GPUI**：
   - 它是用原生 Android View 模拟 GPUI API 子集（部分样式无效、把 crate 改名 `package = "gpui-android"` 当 `gpui` 导入），不是 GPUI 渲染器，不能跑共享 GPUI 视图，且属于兼容映射壳。
4. **开启 `gpui-ohos` 的 `fast` feature 或强搬桌面 `gpui-component` 全库与桌面 `qaqh-gpui-*` 到手机**：
   - `fast` 会把 `gpui` 别名到 `gpui-fast 0.1.23`，与 `gpui-component` 的 `gpui-fast 0.1.25` 类型错位；`gpui-component` 16.5 万行面向桌面鼠标/编辑器交互、`ohos` cfg 为 0 且移动编译未验证；桌面 `qaqh-gpui-session` 5 万行绑死 `qaqh-github`/`alacritty_terminal`/远端 daemon 的 `qaqh-gpui-wire`，与本机自治手机模型不符。
5. **把 GPUI 塞进现有 ArkUI/Compose 页面当局部 View（同时保留两套业务页面树）**：
   - `gpui-mobile` 宿主是 `NativeActivity` 全屏窗口 + `GpuiPlatformView`（原生 View 盖在 GPUI 上方），不支持像 Compose `AndroidView` 一样方便地在 Kotlin 页面里嵌小 GPUI 块；鸿蒙虽用 `DefaultXComponent`，但业务页面两套并存会导致双份导航/双份输入状态/双倍维护。既然力推 GPUI，就**原子替换业务渲染层**，系统壳只留宿主与 `PlatformBridge`。
6. **直接依赖 `gpui-mobile` 默认全开的 30 个 `packages` 插件当跨端系统桥**：
   - 默认含 `webview` 违反 ADR-0046；`maps`/`audio`/`video_player` 等存在注释 TODO 或 `Err("not supported")` 桩；且鸿蒙端对应插件是另一套 `@ohos-rs` beta HAR，两端直接调各自插件会让权限和错误语义双轨分叉。统一走 `qaqh-mobile-core` 的 `PlatformBridge`（内部按需、经真机验证后才考虑复用个别已成熟包封装）。
7. **在 GPUI 里照搬 `gpui-mobile` example 的 `reqwest 0.12.15` / `gpui-kit-native-http` 或在 GPUI UI 线程阻塞 `block_on`**：
   - 会引入第二套 `reqwest 0.12` + `aws-lc` 破坏 TLS 单栈与 OHOS 编译；在 UI 线程 `block_on` 会卡死 GPUI 帧循环（GPUI `Application::run` 本身在 native 栈阻塞跑事件循环）。模型网络一律走 `qaqh-llm`（reqwest `0.13` 单栈 + `tls_certs_only`），跨 runtime 通信走 channel 与 foreground executor。
8. **为未来跨设备松口预授权发明私有 JSON/HTTP 轻协议**：
   - 松口收敛为“轻量 QUIC（如 `quinn`）承载 RingingV3 `postcard` 与移动精简域子集”，保住严格同版握手、强类型 DTO 与单源协议；旧鸿蒙 V2 因私有 HTTP/SSE 被后端拆除后 81 天整体报废就是前车之鉴。

---

## 4. 后果

### 4.1 收益
- 鸿蒙与 Android 的聊天/文档/审批界面用**同一套 Rust GPUI 视图代码**，UI 点击与渲染和 Rust 内核同进程通信（无 NAPI/UniFFI 逐方法开销，无 JSON 桥）；业务 UI 不再拆两套语言维护。
- `qaqh-mobile-core` 保持纯 Rust 无 UI 依赖，Windows 宿主直接跑全部大脑/文档/权限测试；Android 先行开发让模型网关、文档解析、工具权限矩阵不等鸿蒙上游适配就能真机验收。
- 网络模型层复用 `qaqh-llm` 四协议网关（只改 reqwest feature 为 `rustls-no-provider` 做 target 分治），OHOS 用 `ring` 避开 `aws-lc-sys` 且 host/Android 保持 `aws-lc-rs` 唯一 provider。
- GPUI 原生 GPU 自绘符合 ADR-0046“无 WebView 原生可视化”路线；采用全新包名 `io.qaqharness.android` / `io.qaqharness.ohos` 直接摆脱旧包身份包袱，无需数据迁移兼容层。

### 4.2 代价、风险与失败模式（如实记录）
1. **上游工程期风险**：两个平台后端都在快速迭代（有 bug 即修但接口与行为未冻结），必须 git SHA 锁定升级而非自动跟随；`gpui-mobile` 上游 CI 无设备测试、clippy `|| true`、`x86_64` 自标未测；`gpui-ohos` 上游无 GitHub Actions CI、bus factor 小。质量保障责任主要落在本仓自己的 CI 与真机验收矩阵上。
2. **鸿蒙侧 `beta` 包与上架剪贴板 ACL 风险**：`openharmony-ability*` Rust/ohpm 家族暂时全为 `1.0.0-beta.*`（靠 §J 白名单表精确锁与退出条件约束）；GPUI 自绘文本框粘贴若走 `READ_PASTEBOARD` 需 ACL 签名 Profile（第 21 条已要求显式验证或系统粘贴桥，不得静默带病上线）。
3. **Android 系统壳重写量与 R8/release 坑**：业务 UI 从 Compose 全换 GPUI 后，Kotlin/Java 仍需新写一套薄 `PlatformBridge` 系统类与 Activity 生命周期桥，并配好 Java 源集同步脚本、`android.app.lib_name`、R8 keep 规则（防 `embedded-dex`/JNI 类被剥离）与 release 真机验证。GPUI 自绘不走普通 Android View，Robolectric/Roborazzi 不再适用，UI 自动化依赖 `accesskit` + UIAutomator 与真机截图检查。
4. **IME、字体度量与线程/内存开销**：两端文字系统实现不同（度量差异需自适应布局）；GPUI `InputProxy` IME 仍在活跃修 bug，需真机测中文输入；`gpui-ohos` 自带 `smol`/`OhosDispatcher`（上限 64 worker）与 tokio runtime 叠加，需实测线程与 RSS 峰值；GPUI + wgpu 相对原生 UI 会增加安装包与内存开销（Android emoji 若需打包 Noto 字体约 +10 MB），Phase 0/1 必须记录实测数据。
5. **对仓库门禁与跨 crate 的影响**：
   - `core/crates/qaqh-llm` 改 `rustls-no-provider` + target-split `rustls` 会影响 `core` 下所有消费 `qaqh-llm` 的 crate（需全量检查 `core` 内是否有绕开 `secure_http_client` 自建裸 `reqwest::Client` 未装 provider 的点，跑定向测试确认）。
   - 新建 `mobile` 第 6 个 workspace 必须同步 `scripts/bump-version.py`、`justfile`、`AGENTS.md` 5→6 描述，否则版本门禁漏管；`bump-version.py` 离线 `cargo metadata --offline` 要求事先缓存好 GPUI git 依赖与所有 crates（先联网 `cargo fetch` 再 `just bump`）。
   - `core/Cargo.lock` 在删除 `qaqh-ffi`/`qaqh-harmony-napi` 与改 `qaqh-llm` 时同步刷新；并发协作期遵守 §B 第 8 条文件所有权分区，严禁 `git checkout`、严禁覆盖 Owner 正在适配的鸿蒙文件。

---

## 5. 落地清单（当前全部未实施；Phase 轨道按“Android 先行、鸿蒙上游 Owner 适配并行”组织）

### 轨道 0-A：Android 与共享内核先行轨道（代理/实现会话执行）

#### Phase 0-A — 基础依赖改造、工具链与最小 GPUI Android 冒烟
- [x] 完成 ADR-0106 v2（GPUI 前端、Android 先行、Owner 鸿蒙上游适配）修订、索引更新及评估报告状态对齐（本轮文档工作完成）。
- [ ] 在内存充足机器/CI（或本机释放内存且每次 `cargo` 前运行 `scripts/cargo-guard.ps1`）完成 `qaqh-llm` TLS 改造（第 23–24 条）：`rustls-no-provider` + target-split `rustls` + `ensure_crypto_provider()` + `tls_certs_only`；红→绿证明未装 provider 会失败而经入口必成功；`cargo test -p qaqh-llm` 独立单 crate 全绿；Windows host `ring` 编译单元为 0。`rustup target add aarch64-linux-android`（已装则核对）并同步 `aarch64-unknown-linux-ohos` 工具链准备（供后续鸿蒙线用）。
- [ ] 编写 `scripts/check-mobile-deps-stable.py` 初版（第 32 条三类断言 + 《GPUI 临时预发布锁表》解析）并先对现状跑出**红灯**（旧 `material3 1.5.0-rc01`/`jankStats 1.0.0-beta02`/V2 残留触发失败）。
- [ ] 建 `mobile/Cargo.toml` 与 `mobile/.cargo/config.toml`，`members` 首批只含三个真实 crate 目录：`qaqh-mobile-core`、`qaqh-mobile-ui-gpui`、`qaqh-mobile-android`（**此时不预建 `qaqh-mobile-ohos`**）；同 PR 物理删除 `mobile/harmony/smoke/napi-core`。
- [ ] 最小 Android GPUI 冒烟打通（先做技术验证再做全业务）：
  - `mobile/android` `namespace`/`applicationId` 设为 `io.qaqharness.android`（包目录迁 `io/qaqharness/android`），引入 `gpui-mobile`（`git` + 固定 `rev`，`default-features = false`，关 `webview`）与 `gpui = "=0.3.0"`；
  - 写 Java 源集同步脚本（`cargo metadata` 解析 `gpui-mobile` `manifest_dir` → 拷 `src/android/java` 必要文件到 `build/generated/gpuiJava` → 挂 `sourceSets`）与 `MainActivity : GpuiInputActivity` + `android.app.lib_name`；
  - `cargo-ndk 4.1.2` 编译 `qaqh-mobile-android` 出 `.so`，真机安装运行 `#[unsafe(no_mangle)] fn android_main` 渲染最小 GPUI 页面；**同时实测 `x86_64` 模拟器是否可运行**（上游标未测，验证结果回填 ADR；若 x86_64 模拟器驱动不可用则明确 CI 模拟器策略而非隐瞒）；
  - 在真机上跑通 `InputProxy` 中文输入初验、后台/前台切换 surface 重建无黑屏、`cargo test -p qaqh-mobile-core` 宿主绿、`mobile/Cargo.lock` 满足 `gpui` 唯一 `0.3.0`、`gpui-pre` 为 0、`reqwest` 仅 `0.13.x`。

#### Phase 1-A — Android 本机大脑、共享 GPUI 视图与原子切换
- [ ] 实现 `qaqh-mobile-core` 核心闭环：`store`（rusqlite bundled + Blob 目录）、`session` Actor（快照/`seq` 流、`before_ord`/`epoch` 分页与 `StaleCursor` 红→绿测试、取消令牌测试、崩溃不伪造成功测试、Driver Seat 词 0 命中）、`docs` 文档管道（导入沙箱化、`lopdf` 上限抽取、`hayro` 中文 PDF 页图样张与体积记录、薄 OOXML DOCX 读写、`calamine` 表格）与 `gateway` BYOK（`qaqh-llm` 流式调用，Keystore 取 Key，日志零泄密；Windows 宿主 mock 模型流全链路测试）。
- [ ] 实现 `qaqh-mobile-ui-gpui` 首版共享视图（会话列表、消息流与 `RichBlock` 块渲染、输入区与取消/发送、审批弹窗/卡片、文档库列表、基础设置 BYOK 输入页——全部纯 `gpui` API，无平台插件 import）；关键控件配 `role`/`aria_label`。
- [ ] 在 `qaqh-mobile-android` 实现完整 Android `PlatformBridge`（JNI `0.22` → `io.qaqharness.android.bridge` 的 Kotlin/Java 系统类：SAF 导入导出、系统 Photo Picker、Keystore、权限查询/系统申请、系统分享与 Intent 白名单、通知与点击深链）；GPUI UI 线程与 core tokio 任务严格非阻塞跨 channel 通信。
- [ ] 落地 R0–R3 审批与工具矩阵（首期 R0 文档解析/检索/计算 + R1 沙箱文档保存 + R2 Save Picker 导出/分享；未实现的 R3 敏感工具不注册假壳）；红→绿覆盖越权参数拒绝、跨对象授权不越权、拒绝审批无副作用、超时取消幂等。
- [ ] **Android 原子切换 PR（验收全绿后合并）**：
  - 删除旧 Compose 业务页面、`CoreClient.kt` 假壳与 `com.qaqh.harness` 包源；物理删除 `core/crates/qaqh-ffi` 并清 `core/Cargo.toml` `members`；清理旧 Compose BOM/Material3/Robolectric/Roborazzi 依赖（纯 GPUI 无 Compose 代码时）及 `libs.versions.toml` 的 `1.5.0-rc01`/`1.0.0-beta02` 残留；
  - 同步 `scripts/bump-version.py`（6 workspace + 双端 `versionName`/`versionCode` 写入）、`justfile` 注释/任务、`AGENTS.md` 5→6 段落并实跑 `just bump` 验证幂等（前置先联网 `cargo fetch` 缓存 git 依赖）；
  - 更新 `.github/workflows/android.yml` 为新链路 CI（`--locked` 宿主 Rust 测试、`cargo-ndk 4.1.2` 编 GPUI `.so`、Java 源集同步、`assembleDebug`/`assembleRelease`、R8 keep 检查、`accesskit`/`uiautomator` 冒烟与真机测试矩阵记录），确认 `scripts/check-mobile-deps-stable.py` 对非例外依赖全绿。

### 轨道 0-B / 1-B：鸿蒙 GPUI 上游适配与接入轨道（Owner 主导上游适配，可并行）

- [ ] **Owner 上游适配（Owner 本人负责，数天窗口）**：适配 `ohos-rs/gpui-ohos` 上游，目标满足 §D 第 17 条；按该条第 2 项整理交接物（git URL + 40 位 commit SHA、可移植构建脚本与实测命令、`openharmony-ability*` Rust/ohpm 精确版本与 stable/beta 状态、最小必需 ArkTS 插件清单、真机 `.so` 加载与 IME 初验结论），并填入 §J《GPUI 临时预发布锁表》（若上游已发 `1.0.0` stable 则保持表为空）。
- [ ] **鸿蒙宿主 crate 接入（Owner 或 Owner 明确授权的会话执行）**：
  - 在 `mobile/crates/qaqh-mobile-ohos` 写入真实实现后，**同一 PR** 把 `"crates/qaqh-mobile-ohos"` 追加进 `mobile/Cargo.toml` `members`（不重排/不删 Android 已有成员）；
  - 实现 `#[openharmony_ability_derive::ability]` 入口（`api-26`、关 `fast`、`gpui-ohos` 固定 Owner 交接 SHA），内链 `qaqh-mobile-core` + `qaqh-mobile-ui-gpui`（与 Android 用**同一个根视图类型/构造函数**，不为鸿蒙另写一套 UI）；
  - `qaqh-mobile-ohos` 用 `napi-ohos = "=1.2.0"`（单一 NAPI 宏家族）实现 OHOS `PlatformBridge` 对接 ArkTS 纯函数桥模块（Picker/`photoAccessHelper`、Asset Store、通知/ContinuousTaskRequest、分享/Want）；ArkTS 壳改 `bundleName = "io.qaqharness.ohos"`、`app_name = "QAQHarness"`、`EntryAbility`（`NativeAbility`）与 `Index.ets`（`DefaultXComponent`）。
- [ ] **鸿蒙原子切换与旧代码物理清除 PR**：在真机验证 `.so` 签名加载（含 `.codesign`/HAP 签名策略实测）、中文 IME 与核心文档工具闭环后，同一 PR 物理删除 `core/crates/qaqh-harmony-napi`（含 `core/Cargo.toml` `exclude` 注释段）、鸿蒙全部 V2 `wire/*`、HTTP/租约/SSE 客户端、旧 `AppModel` 传输/抢席/轮询、被 GPUI 取代的 ArkUI 业务页面/View 与 V2 `.test.ets` 测试；更新 `scripts/hard-standard-static.sh` 撤全部旧豁免、纳入 `mobile/crates` 扫描并做双 NAPI 宏检查；新增 Harmony CI workflow（NAPI `.so` 交叉构建、`cargo check --target aarch64-unknown-linux-ohos` 检查共享 UI crate、ohpm/hvigor 构建、ArkTS 桥测试与 codelinter 废弃 API error 门禁）。
- [ ] **鸿蒙真机验收回填（参照评估报告 §7.1 测试项作为验收门禁，不设“否决 GPUI”用途，发现问题由 Owner/对应负责方修至达标）**：中文 IME 连续输入、剪贴板粘贴合规路径（无 ACL `PasteButton`/系统粘贴或 ACL 验证结论）、30 次前后台/旋转/分屏无黑屏崩溃与后台停帧、流式滚屏帧率与 RSS/线程峰值记录、release HAP 体积与字体回退核对。

### 后续另立 ADR（不在本 ADR 内默认实施）

- [ ] 手机端 shell / 本地代码执行沙箱能力评估（必须先解 OHOS 沙箱模型、系统允许范围与安全隔离）。
- [ ] 桌面 ↔ 移动端跨设备互动协议 ADR：按 §H 松口 3 评估轻量 QUIC（`quinn` 最新 stable）承载 RingingV3 `postcard` 与移动精简域、配对与设备身份绑定、Blob 同步；bump `PROTOCOL_REV` 并跑回环红→绿不变量测试。
- [ ] 移动 GPUI 与桌面 GPUI 之间是否抽取共享纯视觉子组件（仅当目标组件经 Android/OHOS target 编译与触摸 UX 验证后，评估抽取窄 crate；**不预设共享桌面 `qaqh-gpui-session` 业务壳**）。
- [ ] 本地 OCR、内嵌相机取景、生物识别强门禁、公网 `iroh`/Relay 中继互联（如局域网 `quinn` 不够用时）。

---

## 6. 本轮（v2 修订 ADR 时）验证与未验证声明

- **本轮已做（文档与静态核实）**：完成上游源码审计（`itsbalamurali/gpui-mobile` `3119271...`、`ohos-rs/gpui-ohos` `7bf286d...`、`longbridge/gpui-mobile` `7548ebc...`），逐项核对根 `Cargo.toml`、`src/lib.rs` 入口代码（含 Android `android_main` 与 `shared.into_rc()`、OHOS `#[openharmony_ability_derive::ability]` 与 `cx.open_window`）、示例 `Cargo.toml` 的 `reqwest 0.12.15` 胶水坑、ArkTS `NativeAbility`/`DefaultXComponent`/`ohrs` 构建脚本、插件 `Cargo.toml` 与 ohpm 版本，以及本机 `desktop` GPUI 依赖与 `gpui-component`/`gpui-base` 缓存源码规模与 cfg 计数。用 `edit`/`write` 更新了 ADR-0106、索引、旧文标注与评估报告，并用脚本校验相对链接与 ADR 小节交叉引用。
- **本轮未做（明确不冒充实测）**：**未修改任何 Rust/ArkTS/Kotlin/Cargo/Gradle 业务代码或构建配置**，**未运行任何 `cargo` 构建/测试、`ohrs`、`hvigorw`、`ohpm install` 或真机安装**。`gpui-mobile` 在 `x86_64` 模拟器上的运行、`openharmony-ability` beta 家族精确锁表、Owner 上游适配后的 `gpui-ohos` commit SHA 与最小插件集、两端同链 `qaqh-llm` 后的线程与内存实测、剪贴板 ACL 路径，均列入上述 Phase 0–2 红→绿实测清单。  
  （注：v1 中“`ohrs` 对应 `OHOS_NDK_HOME` 拼接 `<OHOS_NDK_HOME>/native/llvm`”属于 `ohrs` 自身源码行为，而上游 `gpui-ohos` 使用 `ohrs`；本仓若用 `ohrs` 构建 `qaqh-mobile-ohos` 需按 `ohrs` 规则设置环境变量，若改用直接 cargo 构建则由构建脚本显式配置 clang linker/sysroot——具体以 Owner 上游适配交接的已验证构建脚本为准。）
