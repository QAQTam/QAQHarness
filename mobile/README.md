# QAQHarness Mobile（重写基线）

移动端正在整体重写，唯一权威设计决策为 **[ADR-0106](../docs/adr/0106-mobile-autonomous-rust-core-and-bindings.md) v2**（当前状态：`已采纳（未实施）`——ADR 已定稿，代码尚未重写落地）。

## 产品定位与命名

- **品牌与显示名**：`QAQHarness`
- **产品形态**：手机端本机自治的独立产品（**大脑在手机端**，初期**不直接连接电脑**，不开任何本地网络监听端口）。
- **核心能力（首期）**：基本文档处理（PDF / DOCX / 表格 / 文本 / 图片附件）与按移动端权限模型自实现的简单工具调用。
- **渲染前端**：统一采用 **GPUI**——鸿蒙用 **`gpui-ohos`**，Android 用 **`gpui-mobile`**（`itsbalamurali/gpui-mobile`），两端共享同一套 Rust GPUI 视图层 `qaqh-mobile-ui-gpui`；原生侧仅保留系统宿主壳与 `PlatformBridge` 系统桥，不写 ArkUI/Compose 业务页面。
- **推进顺序与分工**：**Android 先行铺开改动**；鸿蒙上游 `gpui-ohos` 适配由**所有者本人负责**（数天窗口期），适配完成前不阻塞 Android，两侧按 `qaqh-mobile-core` 与 `qaqh-mobile-ui-gpui` 的纯 Rust 契约解耦（文件所有权分区见 ADR-0106 §B 第 8 条）。
- **明确延后**：手机端 Shell / 任意子进程执行（后续专项 ADR 研判）；桌面 ↔ 移动端跨设备互动（后续专项 ADR 评估轻量 QUIC 承载 RingingV3 `postcard`）。
- **包名**（两端刻意不同，满足鸿蒙上架约束）：
  - HarmonyOS：`io.qaqharness.ohos`（替换旧 `com.qaqh.harmony`）
  - Android：`io.qaqharness.android`（替换旧 `com.qaqh.harness`）

## 目标代码结构（待实施）

```text
mobile/
  Cargo.toml                        # 第 6 个 Cargo workspace（与全仓 lockstep 版本同步）
  crates/
    qaqh-mobile-core/               # 纯 Rust 移动本机大脑（不含 GPUI/NAPI 依赖，宿主直接单测）
    qaqh-mobile-ui-gpui/            # 两端共享 GPUI 视图层（只依赖 gpui = "=0.3.0" 与 core）
    qaqh-mobile-android/            # Android GPUI 宿主（android_main + gpui-mobile + JNI PlatformBridge）— 先行
    qaqh-mobile-ohos/               # 鸿蒙 GPUI 宿主（gpui-ohos + napi-ohos PlatformBridge）— 真实代码落地时才入 members
  harmony/                          # ArkTS 仅保留 NativeAbility / DefaultXComponent 壳与桥模块；io.qaqharness.ohos
  android/                          # GpuiInputActivity 宿主与 Kotlin/Java 系统桥类；io.qaqharness.android
```

跨 workspace 仅复用无桌面运行时耦合的基础设施 crate：`qaqh-llm`（模型网关）、`qaqh-config-schema`（Provider/模型 DTO）与 `qaqh-tool-core`（工具/消息 IR）。**不复用** `qaqh-core`、`qaqh-engine`、`qaqh-sandbox` 或旧 `qaqh-ffi`；不依赖 `gpui-pre` 独立 crate 或 crates.io 的占名空壳 `gpui-mobile 0.1.0`。

## 配套审计与评估材料

- `docs/mobile-core-kernel-design.md`：`qaqh-mobile-core` 移动本机 Agent 内核后端设计稿与 `../core` 源码级复用审计（复用白名单子集、`qaqh-llm` 实测陷阱与规避、移动 VFS `fs/`、R0–R3 + OS 能力双平面提权、存储与上下文真值、测试矩阵与待 Owner 拍板项）。当前仍为**设计稿（未实施代码）**。
- `docs/eval-gpui-ohos-and-gpui-mobile.md`：`gpui-ohos` 与 `gpui-mobile` 的源码级静态审计报告（含 `longbridge/gpui-mobile` 与 crates.io 占名空包辨析、与桌面 `gpui 0.3.0` 同源性核对、IME/剪贴板 ACL/版本锁风险与测试项）。其中原“先做原生 MVP 再定 UI”的建议已被所有者 GPUI 拍板取代，审计事实与测试项作为实施验收依据。

## 文档有效性说明

以下旧文档已在文件顶部标注**已废止**或**部分取代**，禁止作为新实现依据（保留仅作历史追溯）：

- `harmony/docs/handoff-m0-protocol.md`（已废止）
- `harmony/docs/handoff-m1-client.md`（已废止）
- `harmony/docs/handoff-m2-monitor.md`（已废止，含 2026-10-05“暂不引入 Rust core”决策已被推翻）
- `harmony/docs/handoff-m8-config-byok.md`（已废止）
- `harmony/docs/smoke-ohos-napi-toolchain.md`（旧冒烟工程废止；真机 `.so` 双向调用欠账由新鸿蒙轨道验收覆盖）
- `harmony/docs/design-tablet-refresh.md`（部分取代：仅设计 token/平板布局思路可参考，V2 数据层与排期作废；小艺暂缓维持）
- `harmony/docs/research-xiaoyi-agent.md`（调研参考保留，小艺仍为延后项）
- `android/HANDOFF.md`、`android/PLAN.md`（已废止）
