# `qaqh-mobile-core` 移动本机 Agent 内核设计与桌面核心复用审计

- **文档性质**：后端核心设计分析与实施方案（**设计定稿建议稿，尚未实施任何代码**）。
- **权威基线**：[ADR-0106 v2](../../docs/adr/0106-mobile-autonomous-rust-core-and-bindings.md)（状态：`已采纳（未实施）`）、[mobile/README.md](../README.md)、[GPUI 评估报告](eval-gpui-ohos-and-gpui-mobile.md)。
- **取代关系说明**：评估报告 §7 曾建议“先做原生 MVP 再定 UI”，该建议已被 ADR-0106 v2 的 GPUI 决策明确取代；本设计遵循 ADR-0106 v2。ADR-0106 未细化的 `fs/` 内部结构、移动“提权”状态机、存储模型真值与工具运行时细节，由本设计补齐；若本文与 ADR-0106 条款字面冲突，以 ADR-0106 及仓库所有者（Owner）拍板为准（需拍板项集中列于 §12）。
- **审计方法**：通读 ADR-0106 v2 全文与 `docs` 材料，并对 `../core`（`core/crates/*`）及 `scripts/hard-standard-static.sh` 做了源码与 `Cargo.toml` 级核查。下文引用的文件行号均为本次审计时 `main`（`7739f426`）上的实测位置，非凭记忆推断。
- **当前工作区事实**：commit `b2e04e7d` 已物理删除旧 `mobile/android`（Compose/V2 客户端）、旧 `mobile/harmony`（ArkUI/V2 客户端）与旧文档；本地磁盘上的 `mobile/android/`、`mobile/harmony/`、`mobile/mobile-core/` 目前只剩**空目录壳**。`mobile/` 下尚无 `Cargo.toml` workspace。

---

## 0. 一页结论（TL;DR）

1. **做“原生移动大脑”，不做“桌面 daemon 的裁剪移植”**。
   `qaqh-mobile-core` 落位 **`mobile/crates/qaqh-mobile-core`**（ADR-0106 §B.6 规定路径；磁盘上空壳目录 `mobile/mobile-core/` 应清理以免误用），保持纯 Rust、**零 GPUI / 零 NAPI / 零 UniFFI / 零 JNI**、建议做到 **`#![forbid(unsafe_code)]`**（所有 unsafe 只存在于两端宿主 crate 的 JNI/NAPI/fd 边界内）。Windows 宿主 `cargo test -p qaqh-mobile-core` 可全量跑通会话、审批提权、`fs/`、文档解析、存储崩溃恢复与模拟模型流。
2. **桌面核心复用方针：只直接链 3 个白名单 crate，其他只“抄思想/算法模式”本地重写**。
   - **直接链接**（ADR-0106 §B.7 白名单）：`qaqh-llm`、`qaqh-config-schema`、`qaqh-tool-core`。
   - **只在类型子集上直接链接，禁止用其上下文/权限/IO 类型**：
     - `qaqh-tool-core`：只用 `model::{Message, ContentPart, ToolCall, Reasoning, ProviderState, ...}`、`ToolDef`/`ToolFunction`、`ToolOutputPayload`/`ToolStatus`/`ToolPayloadError`/`ToolImage`；**禁用** `tool_api::{ToolCallContext, ToolDescriptor, ToolInteractionHost}` 与 `permission`（它们的 `ToolCallContext` 内嵌桌面 `PermissionLevel::SkipPermissions`、`SandboxSpec`、shell/exec 字段）。
     - `qaqh-config-schema`：只用 `provider` 纯 DTO（`ModelSelection`、`ProviderUsage`、`RetrySpec`、`ThinkingParamMode`、`Wire`、`ModelCapabilities` 等）；**禁用** `platform::data_dir()/home_dir()/ensure_data_root()`、`image_store`、`policy::{PermissionLevel, SandboxSpec, SandboxBackend}`。
     - `qaqh-llm`：走公开 `chat_stream` + `ProviderConfig` + `probe_models` + `ErrorKind`/`RetrySpec`（详见 §2.3 对 `chat_stream` 图片投影、取消与响应上限的源码实测结论与规避/上游小补丁方案）。
   - **本地重写、只吸收设计**（不链 crate）：`qaqh-engine`（`session_loop`/`tool_batch`/`tool_dispatch`/`interaction_broker`/`context_compact`/`progress`）、`qaqh-session`（事件追加+快照、`replay_ring`、`owner` 生命周期）、`qaqh-tool-fs`（读窗口预算、原子写、`expected_sha256` 乐观锁、diff 预览思路）。
   - **明确不链接**：`qaqh-core`、`qaqh-engine`、`qaqh-sandbox`、`qaqh-tools`、`qaqh-ffi`、`qaqh-client`、`qaqh-transport`、`qaqh-auth`、`qaqh-session`、`qaqh-tool-fs`、`qaqh-tool-exec`、`qaqh-tool-pty`、`qaqh-tool-ptc`、`qaqh-tool-explore`、`qaqh-gitx`、`qaqh-mcp`、`qaqh-skills`、`qaqh-subagent`（理由逐一见 §2.1）。为从构建图上锁死 HTTP 单栈，**`qaqh-mobile-core` 自身也不直接声明 `reqwest` 依赖**，模型网络请求全部经由 `qaqh-llm`。
3. **手机“提权”必须本地重造，不能搬桌面 `sandbox-exec` 逃逸模型**。
   桌面“提权”（`escalate_reason`）指的是**逃逸 OS 进程沙箱（Landlock/Seatbelt/MXC/bwrap）+ 放开网络 + 审批放行**。手机上 OS 沙箱就是 App 自身（Android SELinux UID、鸿蒙应用沙箱），没有“给子进程换沙箱参数”的概念。移动端提权设计为**三个正交平面相乘**：
   > **有效权限 = 平面 A：内核用户授权（R0–R3 风险 + `Once`/`Session` 授权账本） × 平面 B：OS 能力状态（运行时权限 / 系统 Picker 闭环 / 特殊访问 / 安全存储凭据） × 平面 C：生命周期与在场状态（前台/后台/锁屏/生物识别）**
   - **第一原则：系统 UI 委托优于权限申请**（能用 SAF Save Picker、系统分享面板、`ACTION_INSERT` 日历预填、Photo Picker、拍照 Intent 让系统替用户把关的，绝不申请广泛 OS 权限）。
   - **消除双弹窗**：严格执行 ADR-0106 §F.22 的“系统 Picker/系统确认闭环 **或** 单次审批（`Once`）”——系统 Picker/分享面板本身就是 `Once` 物理确认闭环（`ResolutionSource::SystemPicker`），不再叠一张重复的内核确认卡；无系统确认的外部动作（如白名单 URL 拉起、静默写沙箱 `/workspace`）才走内核审批卡。
4. **`fs/` 必须移动特化：虚拟挂载命名空间（VFS）+ 外部 URI 句柄化 + 流式 fd 拷贝 + CAS Blob**。
   - 模型只认识 3 个虚拟挂载根：`/docs`（导入文档的派生只读文本视图）、`/workspace`（跨会话持久草稿，R1 可写）、`/scratch`（当前会话暂存，R1 可写）。内部 DB、CAS、密钥目录在物理上不挂在任何模型可见根下。
   - 外部文件（Android SAF `content://`、鸿蒙 `DocumentViewPicker` URI）**对模型只暴露 `doc_id` / 内部句柄，绝不暴露裸 URI 字符串，也绝不调 `std::fs` 直接开外部 URI**。导入在系统 Picker 回执后**立即流式拷入 App 沙箱**（边拷边算 sha256、限字节、查磁盘余量、`.tmp` + fsync + 原子 rename），不依赖 Android 持久 URI 授权（避开每应用约 512 个持久槽位耗尽坑），也不依赖鸿蒙 `authMode`（仅 2-in-1 有效）。
   - 大数据跨语言边界走 **fd 所有权转移（`ParcelFileDescriptor.detachFd` → Rust RAII `File`）或有界背压 chunk 流**，严禁一次性 `readBytes()` 经 JNI/NAPI 传大 `byte[]`（防 JVM 堆 OOM 与 double-close/fd 复用事故）。
   - 凡进入模型上下文或被工具结果引用的图片/文本 Blob 一律存 **`filesDir` 下持久 CAS**（按 sha256 前 2 位分桶），不放系统可随时清理的 `cacheDir`；`cacheDir` 只放可重建缩略图缓存。
5. **存储与上下文模型直接从第一天按 ADR-0092 的正确方向落地**。
   - `context_entries` 存权威 `qaqh_tool_core::model::Message`（含全部四协议的 `ProviderState` / reasoning 签名，绝不只存前端 `BlockView` 再逆向还原），UI `timeline_blocks` 在**同一 SQLite 事务**内单向投影生成；Blob 引用用显式 `content_refs` 索引表做 GC（禁止桌面曾出现的 `instr(payload_json, ?)` 全表扫字符串）。
   - 上下文用量放在 **Session Actor 状态字段**里（不抄桌面 `context_usage.rs` 的 `thread_local!`——tokio 多 worker 下任务跨线程迁移会读错水位）。
   - 任何终结路径（成功/拒绝/取消/超时/崩溃恢复）都为每个已落盘 `ToolCall` 补齐终态 `ToolResult`；崩溃重启把非终态回合与挂起审批如实标 `Cancelled`/`Expired`，绝不伪造 `Completed`。

---

## 1. 基线约束核对与仓库硬门禁（实现前必须内化的红线）

### 1.1 ADR-0106 v2 对产品与运行边界的硬约束

| 维度 | 硬约束 | 对本内核设计的直接后果 |
| --- | --- | --- |
| 自治与网络 | 手机本进程内闭环（M2 大脑）；**不开任何 TCP/HTTP/WebSocket/QUIC/UDP 监听端口**；不连 PC daemon；不依赖 `qaqh-client` | 零 IPC server、零 RingingV3 socket；UI 与 core 同进程 Rust 函数/channel 通信；`qaqh-protocol` 的 `PROTOCOL_REV`/`SCHEMA_VERSION`/指纹零改动 |
| Shell/子进程 | 首期排除 shell/任意子进程，不注册 `shell`/`bash`/`sh`/`exec` 工具，**不写返回“未实现”的假壳工具** | `tools/builtin` 只注册真实可用工具；不依赖 `tokio` 的 `process` feature；不依赖 `process-wrap`/`portable-pty` |
| UI 边界 | core 严禁依赖 `gpui`/`gpui-mobile`/`gpui-ohos`、NAPI/UniFFI 宏；业务真值不外溢到视图层 | core 只暴露纯 Rust DTO + `RichBlock` AST + `seq` 事件流；GPUI `Entity` 只存视觉临时状态 |
| 线程纪律 | core 用独立 tokio multi-thread runtime（2–4 worker，有界队列）；GPUI 原生 UI 循环上严禁 `block_on` 做解析/网络/大 IO | core 门面方法**不返回需要在 UI 线程 `block_on` 的 future**：命令入队走 `Handle::spawn` + channel 回执，UI 异步 `await` 非阻塞 channel；PDF/zip/SQLite 走专用线程或 `spawn_blocking` |
| 权限红线 | Picker 优先、沙箱默认、最小 OS 权限声明；禁 `MANAGE_EXTERNAL_STORAGE` 与鸿蒙受限存储 ACL；无 `skip-permissions` 后门；R0–R3 统一门 | 本地 `RiskTier { R0, R1, R2, R3 }` 替代桌面 `PermissionLevel`；`ApprovalScope` 仅 `Once`/`Session`（R2/R3 强制 `Once`） |
| 永不声明/实现 | 任意 shell/exec、`SEND_SMS`、后台静默 `CALL_PHONE`、改安全设置、读他应用私有数据、读取通知内容 | CI 用 **Manifest 静态白名单（allowlist）** 校验，而非只查黑名单 |
| 文档库版本 | `lopdf =0.48.0`（`extract_text_with_limit`）、`hayro =0.10.0`（默认 embed-fonts/cmaps）、`zip =9.10.1`（仅 deflate）、`quick-xml =0.43.0`、`calamine =0.41.0`、`rusqlite =0.44.0`（`bundled`） | 全部精确 `=` 锁 stable，禁止 `pdf-extract`/`docx-rs`/`docx 1.1.2`/`pdfium` |
| TLS/HTTP | §G：`qaqh-llm` 改 `rustls-no-provider` + target-split `rustls`（非 ohos `aws_lc_rs`，ohos `ring`）、`ensure_crypto_provider()`、`webpki-root-certs` + 平台附加根、`redirect::Policy::none()`；禁 `danger_accept_*` | 属 Phase 0-A 前置改造；core 不另建 HTTP client；`mobile/Cargo.lock` 保证 `reqwest` 仅 `0.13.x` 单版本 |
| 文件规模与代码规范 | 每文件拆小、零 `serde(alias)`、零 `legacy_*`、Fail-Closed 不吞错、测试 `--locked` | 本文目录树按**单文件 ≤580 行**预算拆分（原因见下节 `gate-10`） |

### 1.2 `scripts/hard-standard-static.sh` 与 workspace 继承的实测补充（ADR 未写全的坑）

实读 `scripts/hard-standard-static.sh` 与 `core/Cargo.toml` 后，以下细节直接影响 `qaqh-mobile-core` 的命名和模块划分（ADR-0106 §B.33 计划把 `mobile/crates` 纳入 HS 扫描）：

1. **新文件预算是 `< 600` 行，不是 `≤ 1,000` 行**：
   - `gate-10`（`hard-standard-static.sh:524`）为“上帝文件零净增 / **新文件 < 600 行** / `ignore` 与 `dead_code` 只减不增”。ADR §E.18 写“每文件 ≤1,000 行”是上限红线，真正卡 CI 的是 **600 行**。因此本设计所有新文件按 **≤580 行**预算拆分。
2. **`pub struct` / `pub enum` 全仓唯一性门禁（`gate-3` / `gate-4`）——移动端极易误撞名**：
   - `gate-3`（第 220–222 行）：`pub struct Message` 全仓计数必须为 1（属于 `qaqh_tool_core::model`）。移动端**严禁**定义 `pub struct Message`。
   - `gate-4`（第 231–244 行）硬编码 12 个符号要求全仓 `count == 1`：`TodoItemView`、`TodoListSnapshot`、`WorktreeView`、`InterAgentEnvelope`、`InterAgentDelivery`、`ToolError`、`UsageInfo`、`GoalStatus`、`PermissionGrantScope`、`InputPurpose`、`ExecSessionState`、`SubagentTerminalKind`。
   - 一旦脚本把扫描目录扩到 `mobile/crates`，在 mobile 里定义 `pub enum ToolError` 或 `pub enum PermissionGrantScope` 就会让计数变成 2 直接判红。
   - **移动端命名避让表**：

     | 想要的概念 | 禁用名（撞桌面/gate） | `qaqh-mobile-core` 采用名 |
     | --- | --- | --- |
     | 内核错误 | `ToolError`（且 `qaqh_tool_core::ToolError` 已存在） | `CoreError`（领域/系统错误）、`ToolRunError` 或直接用 `ToolOutputPayload` 错误载荷 |
     | 授权作用域 | `PermissionGrantScope`（`qaqh_protocol` 已定义） | `ApprovalScope { Once, Session }`（本地二值枚举，语义对齐 ADR-0089；无 `Persistent` 变体） |
     | 用量视图 | `UsageInfo` / `ContextUsage` 混淆 | `TokenUsageView` / `ContextBudgetView` |
     | 消息/时间线条目 | `Message` / `BlockView`（`qaqh-protocol` 已有） | 模型消息直接用 `qaqh_tool_core::model::Message`；本地 UI 条目用 `TimelineBlock` / `RichBlock` |
     | 会话摘要 | `SessionSummary`（`qaqh_protocol` 已有） | `SessionSummaryView` |

3. **静态扫描连注释和字符串一起 grep**：
   - `gate-2` 扫 `RINGING_V2`、`/ringing/v2`、`/control/v1` 等字面量；`gate-3` 扫 `Mutex<AgentRegistry>`；ADR Phase 1-A 还要求“Driver Seat 词 0 命中”。
   - 因此 `mobile/crates` 下的代码与 doc comment 里**连提及这些禁词都不要写**（例如不要在注释里解释“我们没有某某 Seat”而把那两个英文单词写进去）。本文档不在 `crates/` 下，不受此限，但实现时要提醒编码会话。
4. **跨 workspace path 依赖仍继承原 workspace 的版本与 lints**：
   - `mobile` 通过 path 依赖 `../core/crates/qaqh-*` 时，这些包仍是 `core` workspace 成员，其 `version.workspace = true`、`edition.workspace = true`、`[lints] workspace = true` 全部从 **`core/Cargo.toml`** 解析（版本 `27.18.0`、edition `2024`、`clippy::unwrap_used = "deny"`、`string_slice = "deny"`、`undocumented_unsafe_blocks = "deny"`）。
   - 所以 `mobile/Cargo.toml` 的 `[workspace.package].version` **必须与 `core` 当前版本完全一致（当前 `27.18.0`）**，并按 ADR §B.9 同步改 `scripts/bump-version.py`（`MANIFESTS` 与 `LOCK_DIRS` 加 `mobile`）与 `justfile`/`AGENTS.md` 的 5→6 workspace 描述。否则 `cargo metadata` 解析版本漂移，`just bump` 直接失败。
   - `qaqh-config-schema/build.rs` 已核实只读环境变量 `QAQH_BUILD_VERSION`（缺省回退 `CARGO_PKG_VERSION`），不执行 `git`、不依赖工作目录相对路径，跨 workspace 编译安全。
5. **其他 HS 门禁**：
   - `gate-8`：**库 crate 禁注册 `#[global_allocator]`**（不要在 core 里设 `mimalloc`；是否给宿主 `cdylib` 换分配器另行实测决定，首期保持默认系统分配器）。
   - `gate-6`：生产代码零未登记 `thread::sleep` 轮询（轮询/看门狗一律用 `tokio::time`）。
   - `gate-9`：`forbid(unsafe_code)` 守卫预算。core 全库 `#![forbid(unsafe_code)]`，JNI `from_raw_fd` 等 unsafe 全部留在宿主 `qaqh-mobile-android` / `qaqh-mobile-ohos` 内并写 `SAFETY:` 说明。
   - Clippy `string_slice = "deny"`：所有字符串截断必须走 `.chars()` 或显式 `is_char_boundary` 安全切片函数（封装在 `tools/budget.rs` 一处）。
6. **工具链与 target**：
   - 根 `rust-toolchain.toml` 锁 `nightly-2026-12-02`（`qaqh-llm`、`qaqh-protocol` 用 `#![feature(portable_simd)]`）。mobile **不建**自己的 `rust-toolchain.toml`，继承根工具链（ADR-0061）。
   - 交叉 target 必须装进这条 nightly 工具链：`rustup target add --toolchain nightly-2026-12-02 aarch64-linux-android`（后续鸿蒙线再加 `aarch64-unknown-linux-ohos`）。Cargo 在 `mobile/` 下运行不读 `core/.cargo/config.toml`，所以在 `mobile/.cargo/config.toml` 写 `[env] RUST_TEST_THREADS = "1"`。
   - 本仓要求每次执行 `cargo` 前先跑 `scripts/cargo-guard.ps1`（Windows）。

### 1.3 OS 权限声明采用“白名单”而非仅“黑名单”（含 `INTERNET` 必要澄清）

- **Android `AndroidManifest.xml`**：
  - 模型调云端 API 必须声明 **`android.permission.INTERNET`**（normal 级、无弹窗；ADR §A.3 禁止的是“监听服务端端口”，不禁止出站 HTTPS 客户端）。
  - 若首期接系统通知提醒（回合完成/大导出完成），可静态声明 `android.permission.POST_NOTIFICATIONS`（声明本身不弹窗，运行时请求才弹，见 §7.4），否则不声明。
  - **禁止**声明 `uses-feature` 为 `android.hardware.camera` 等硬件必选（否则无对应硬件的平板/折叠屏设备会被 Play/商店过滤无法安装）；拍照若未来做，走系统相机 Intent 免 `CAMERA` 权限。
  - 首期 Manifest `<uses-permission>` **白名单建议精确为**：`{ android.permission.INTERNET }` ∪（Owner 确认首期开通知后）`{ android.permission.POST_NOTIFICATIONS }`。任何额外项 CI 直接判红。
  - `android:allowBackup="false"`（理由见 §6.7 云备份防泄密）。
- **鸿蒙 `module.json5`**：
  - `requestPermissions` 首期白名单：`ohos.permission.INTERNET`；若大文件导入启用后台长任务则加 `ohos.permission.KEEP_BACKGROUND_RUNNING`（normal 级）。**不申请** `ohos.permission.READ_PASTEBOARD`、`ohos.permission.FILE_ACCESS_PERSIST`、任何 `READ_WRITE_*_DIRECTORY` 受限 ACL 权限。
  - 鸿蒙“发布通知”走 `notificationManager.requestEnableNotification()` 运行时授权；**严禁** `NOTIFICATION_CONTROLLER`（那是通知监听权限，属 ADR 永不读取通知内容红线）。

---

## 2. `../core` 复用审计：哪些拿来用、哪些本地特化

`core` workspace 共 24 个活跃成员 crate（另 `qaqh-harmony-napi` 在 `exclude` 中且引用已删除的 `qaqh_client::v2`）。逐 crate 核查结论如下。

### 2.1 24 个 crate 处置总表

| crate | 处置 | 实测依据与原因 |
| --- | --- | --- |
| `qaqh-llm` | **直接链接（白名单）** | 只依赖 `qaqh-config-schema` + `qaqh-tool-core` + `reqwest 0.13` 等，零 `qaqh-core`/`engine` 耦合。四协议流式网关成熟，`ProviderConfig` 的 `Debug` 对 `api_key` 打 `<redacted>`（`gateway.rs:244-250`）。须先落 ADR §G TLS 改造，并注意 §2.3 六个源码级陷阱 |
| `qaqh-config-schema` | **直接链接（白名单，但只用 `provider` 等纯 DTO 子集）** | `provider.rs` 的 `ModelSelection`、`ModelSelectionOptions`、`ProviderUsage`、`RetrySpec`、`ThinkingParamMode`、`DeferredToolsMode`、`Wire`、`ModelCapabilities` 等是纯数据类型。但 `platform.rs`/`image_store.rs`/`policy.rs` 强桌面耦合，禁用（见 §2.2） |
| `qaqh-tool-core` | **直接链接（白名单，但只用 `model` 与 `ToolDef`/`ToolOutputPayload` 子集）** | `model/`（`Message`/`ContentPart`/`ToolCall`/`ProviderState` 等）与 `ToolOutputPayload`（`ToolResult` 内嵌类型）可安全同源复用；`tool_api/context.rs` 与 `policy.rs` 是桌面权限/沙箱/exec 形状，禁用（见 §2.2） |
| `qaqh-protocol` | **不直接声明为 core 领域依赖**（会作为 `qaqh-tool-core` 传递依赖存在） | ADR §B.7 要求本地 UI/会话 DTO 自定义，不把桌面 daemon 协议 DTO 当本地接口。`ContentHash` 等纯类型虽无 HTTP，但为避免模型/UI 领域与桌面线缆耦合，本地 ID 用自有 newtype |
| `qaqh-engine` | **禁止链接，模式吸收本地重写** | 依赖 `qaqh-auth`（aws-lc 账号 OAuth）、`qaqh-session`、`qaqh-tool-pty`、`qaqh-tools`、`qaqh-gitx`/`mcp`/`sandbox` 等默认 feature；`service.rs`/`session_loop.rs`/`tool_batch.rs` 深绑 daemon 多客户端/驱动/插件/hook/MCP/exec。其审批挂起、工具批次、进度合帧、压缩水位线思想在 §4/§5/§7 本地精简重写 |
| `qaqh-session` | **禁止链接，本地自建 `store/`** | ① 依赖 `rusqlite = "0.41"`（`features=["bundled"]`），而 ADR 要求 `rusqlite = "=0.44.0"`：`libsqlite3-sys` 声明 `links = "sqlite3"`，同一依赖图出现两个大版本会触发 **Cargo 硬冲突直接拒编**；② `SCHEMA_VERSION = 29` 含 20+ 桌面 daemon 表（`exec_sessions`、`devices`、`workspace`、`team`、`goals`、`handoff`、`surfaces`、`quota` 等）与 `qaqh_protocol::BlockView` 耦合；③ 只吸收其 `ReplayRing`（内存双上限环形缓冲）与 append+snapshot 事务模式 |
| `qaqh-tool-fs` | **禁止链接，算法思路吸收到本地 `fs/`/`tools/`** | ① `default = ["local-fs", "local-exec"]`，`local-exec` 拉 `qaqh-sandbox` 和 `[[bin]] qaqh-fs-sandbox-exec`，`sandbox_fs.rs:26` 走 `SandboxedFsWorker` **子进程**；② 吃 `ToolCallContext`（`SkipPermissions`、`SandboxSpec`、`workspace_root: PathBuf`）；③ `read_image/mod.rs:19` 用进程级全局静态 `IMAGE_REGISTRY` + 全局 `image_store`；④ `read_image/mod.rs:117` 出现 `#[serde(default, alias = "file_path")]`（直接违反零 alias 铁律）；⑤ 基于宿主 POSIX 路径 + `dunce` canonicalize，不适用 SAF `content://`。其 `READ_MAX_*` 读预算、`atomic_write`、精确替换与 `similar` diff 思路在本地重写 |
| `qaqh-sandbox` | **禁止链接** | Linux `landlock`/`seccompiler`（且 `cfg(target_os = "linux")` 在 Android 上为 **false**，因为 Android 的 `target_os = "android"`！）、Windows 非可选 `mxc-sdk`/`windows 0.62`、进程级沙箱 helper。手机上 OS 应用沙箱已隔离进程，无需给子进程套沙箱 |
| `qaqh-tools` / `qaqh-tool-exec` / `qaqh-tool-pty` / `qaqh-tool-ptc` / `qaqh-tool-explore` | **禁止链接** | shell/子进程/PTY/PTC 代码执行与 explore 子代理全部超出首期边界（ADR §A.4）；依赖 `process-wrap`、桌面沙箱或外部进程 |
| `qaqh-mcp` | **禁止链接（首期）** | 依赖 `rmcp`（workspace 默认带 `transport-child-process`）与 `process-wrap`（`tokio` `process`），含 stdio 子进程 MCP；内置 reqwest client 构造。未来若要“远程 StreamableHTTP MCP”须另立窄 ADR（首期不做） |
| `qaqh-auth` | **禁止链接** | `aws-lc`（鸿蒙链禁止）、账号 OAuth 管理器（SIWC/DeepSeek 等）、MCP OAuth 复杂度；移动端首期仅 BYOK API Key，凭证由 `PlatformBridge` 安全存储注入 |
| `qaqh-core` / `qaqh-client` / `qaqh-transport` | **禁止链接** | daemon/IPC/QUIC 远端客户端栈，ADR §A.3 明确排除。旧 Android `qaqh-ffi` 内嵌桌面 daemon 正是被废除的路线 |
| `qaqh-ffi` | **禁止链接（且待 Android 新链路验收 PR 物理删除）** | UniFFI 逐方法桥、全局 `HOST_TOOL_FACTORIES` 每次 `clear()`、事件 19/31 被压成 Debug 字符串、Blob 变占位符、`CoreClient.kt` 假 `emptyList()`/硬编码 `ONCE`（ADR §1.2 实证）。是反面教材 |
| `qaqh-skills` / `qaqh-subagent` / `qaqh-gitx` | **首期不链接** | 不在 §B.7 跨 workspace 三件套白名单内。`qaqh-skills` 还依赖 `cap-std`（OHOS musl 兼容性未验证）；首期文档处理提示词直接内嵌在 core（`include_str!` 或常量）即可。未来若引入用户自定义 Skills 再单开 ADR 评审 |
| `qaqh-harmony-napi` | **禁止链接（待鸿蒙验收 PR 物理删除）** | 引用已删除的 `qaqh_client::v2`，靠整 crate `#![cfg(target_env = "ohos")]` 宿主假绿，被 workspace `exclude` |

### 2.2 三个白名单 crate 内部的“可用子集 / 禁用子集”精确边界

即使对允许链接的三个 crate，也不能 `use` 其全部公开面。建议在 `qaqh-mobile-core` 的 CI/HS 脚本里加一条 `rg` 静态检查直接封死禁用路径：

| crate | ✅ 允许 import 的类型/函数 | ❌ 禁止 import（用脚本 grep 拦截） | 原因 |
| --- | --- | --- | --- |
| `qaqh-tool-core` | `model::{Message, Role, ContentPart, ToolCall, Reasoning, ReasoningKind, ProviderState, ProviderStateFormat, ImageDetail, ImageUrl}`（与 `qaqh_llm::model` 同源）；`ToolDef`、`ToolFunction`、`ToolOutputPayload`、`ToolStatus`、`ToolPayloadError`、`ToolImage` | `tool_api`（尤其 `ToolCallContext`、`ToolDescriptor`、`ToolInteractionHost`、`ToolError`）、`permission`、`v2` 桌面工具注册/派发器 | `ToolCallContext`（`context.rs:163-190`）内嵌 `permission_level: PermissionLevel`（含 `SkipPermissions`）、`sandbox_spec: SandboxSpec`、`workspace_root`、`exec_default_shell`、`exec_host`、`official_web`；`ToolDescriptor` 内嵌 `ToolCategory`/`ToolRisk`（桌面 Write/Destructive/Administrative 四分法）与 `native_text`（桌面 Codex 补丁协议） |
| `qaqh-config-schema` | `provider::{ModelSelection, ModelSelectionOptions, ProviderUsage, RetrySpec, ThinkingParamMode, CacheTokenField, CacheUsageSemantics, DeferredToolsMode, Wire, UserSendMode, OpenRouterProviderRouting, ModelCapabilities, CredentialSource}`（按需） | `platform::{data_dir, home_dir, ensure_data_root, push_data_root}`、`image_store::*`、`policy::{PermissionLevel, PermissionDecision, SandboxSpec, SandboxBackend, NetworkPolicy}`、`exec_log_path` | `platform.rs:29-49` 非 Windows 从 `HOME` 环境变量拼 `~/.qaqh`（Android `HOME` 不可靠，未设时返回相对路径 `.qaqh` 落到只读 cwd）；`image_store` 依赖全局 `data_dir()` 且每次读写做 base64 编解码（见 §2.3）；`PermissionLevel` 含 `SkipPermissions` |
| `qaqh-llm` | `chat_stream`、`ProviderConfig`、`ProviderKind`、`StreamEvent`（`gateway` 版）、`Error`、`ErrorKind`（含 `is_retryable`）、`models_probe::probe_models`/`ProbedModel`/`build_models_url`/`parse_models_payload`、`normalize`/`normalize_with_options`/`NormalizeOptions`/`MissingToolResultPolicy`/`OrphanToolResultPolicy`、`parse_retry_after`/`parse_retry_after_at`/`RetryDirective`、`model`/`ContentPart`/`Message` re-export | 私有模块（本来也访问不到）；不把 `ImageRef` 未经本地消解直接传给 `chat_stream`（见 §2.3 第 3 条） | 公开导出都在 `lib.rs` `pub use` 面，满足 ADR §E.18“不引用私有模块路径” |

> **补充事实**：`image_store.rs`（`qaqh-config-schema/src/image_store.rs`）虽然计划 S0 修好了“落真实二进制字节”，但实测它仍 **① 手写了一套 RFC4648 base64 编解码器（第 7–84 行，未用仓库统一的 `base64` crate，违反 `core/Cargo.toml:43` “手写 Base64 一律退役”约定）；② 读写路径写死 `platform::data_dir().join("images")` 进程全局目录（第 86–88 行）；③ `ext_for_mime` 对未知 mime 一律落 `.png` 后缀（第 164 行），AVIF/HEIC 会被错误命名**。所以移动端持久 Blob 必须自己写流式 CAS（直接写原始字节、sha256 寻址、扩展名按白名单映射或原始 mime 存 DB），**不要复用 `image_store`**。

### 2.3 `qaqh-llm` 六个源码级实测发现与 `gateway/` 对策（极关键）

ADR-0106 §E.18 只写了“基于 `qaqh-llm` 公开导出项构建模型流式调用”，但实读 `qaqh-llm` 内部实现后，有 6 个会直接影响移动端正确性/安全性的细节，必须在设计里显式处理：

#### 发现 1：`secure_http_client` 是私有的；`models_probe.rs` 有独立裸 builder

- `qaqh-llm/src/lib.rs:4` 是私有 `mod adapter;`；`adapter/mod.rs:39` 的 `secure_http_client()` 是 **`pub(crate)`**，外部 crate 无法调用，也不需要直接调用：`chat_stream` 内部的 `chat_sdk.rs:351`、`gemini_sdk.rs:257`、`responses_sdk/mod.rs:308` 等会自建 `EndpointAdapter`，而 `EndpointAdapter::new`（`adapter/endpoint.rs:76`）内部调用 `secure_http_client()`。
- `adapter/android_certs.rs` 实测已实现 `redirect(Policy::none())`，并在 `#[cfg(target_os = "android")]` 下从 `/apex/com.android.conscrypt/cacerts`、`/system/etc/security/cacerts`、`/data/misc/user/0/cacerts-added` 读系统 PEM CA 做 `tls_certs_only`；但**尚未**接 `webpki-root-certs` 与 `ensure_crypto_provider()`，且 OHOS 路径需按 §G 补 `webpki-root-certs`。
- `models_probe.rs:412` 自己调 `reqwest::Client::builder()` 构造探测 client（没走 `secure_http_client()`，根证书/TLS 行为与聊天请求可能不一致）。
- **对策**：Phase 0-A 按 ADR §G 改造 `qaqh-llm` 时，把 `models_probe.rs:412` 和测试夹具一并收敛到同一个内部 client 构造函数（内部统一调 `ensure_crypto_provider()` + 移动端 `tls_certs_only(webpki 根 + 平台根)` + `redirect(none)`），公开 `probe_models` 签名保持不变。这样移动端 `gateway/` 只调公开 `chat_stream` 与 `probe_models` 即自动继承统一 TLS，且 core 不声明 `reqwest` 依赖。

#### 发现 2：`chat_stream` 把四协议的 **User 图片** 全部投影成 `read_image` 文本提示，而非直接发图！

实读四条 `chat_stream` 分支的 `Role::User` 预处理函数：
- `chat_sdk.rs:91-125`（OpenAI Chat）：`ContentPart::Image` 与 `ImageRef` 都变成 `format!("[Image #{img_idx}: {mime}, ~{bytes} bytes — call read_image(image_index={img_idx}) to view it yourself]")`。
- `messages_sdk.rs` `Role::User` 分支（Anthropic Messages）：同样把 `ContentPart::Image` 变成上述 `read_image` 文本。
- `gemini_sdk.rs:61-80`（Gemini）：同样变成 `image_refs` 文本拼进 `combined_text`。
- `responses_sdk/projection.rs:117-127`（Responses）：同样把 `ContentPart::Image` push 成上述文本。

也就是说，`chat_stream` 的 User 图片设计是**桌面“懒加载图片”模式**：模型先看到 `[Image #i ...]` 文本占位，主动调用 `read_image(image_index=i)` 工具，工具结果把真实像素带给模型。`image_index` 在生产调用中从 **0** 开始（`chat_sdk.rs:729` 传 `0`、`gemini_sdk.rs:515` 传 `0`、`messages_sdk.rs:784` 传 `0`，`responses` 内部 `img_idx` 亦从 0 递增），且四个投影器对每个 User `ContentPart::Image` 都严格 `img_idx += 1`。

#### 发现 3：不要把 `ContentPart::ImageRef` 直接传给 `chat_stream`（会读桌面全局 `image_store` 且失败静默丢图）

- 四个 `*_sdk` 遇到 `ContentPart::ImageRef` 时，内部直接调 `qaqh_config_schema::image_store::load_image_b64(sha256, mime_type)`（`chat_sdk.rs:198`、`gemini_sdk.rs:164`、`messages_sdk.rs:356`、`responses_sdk/projection.rs:369`）。
- 这就是 §2.2 说的**全局 `data_dir()/images` 目录**；若读不到，代码是 `log::warn!(...)` 后**把这张图丢掉继续发请求**（如 `chat_sdk.rs:203-205`），模型在没看到图的情况下可能直接幻觉回答！桌面 `context_manager.rs:238-243` 自己也对水合失败做 `log::error!(... fail-closed skip)` 跳过图片（其注释叫 fail-closed，实际上模型端静默少图）。
- 而在 `Role::Tool` 消息里，`ContentPart::Image { mime_type, data }`（**内联 base64，不是 ImageRef**）在四协议下都会成为真实像素：
  - Chat（`chat_sdk.rs:189-195`）与 Gemini（`gemini_sdk.rs:155-160`）：push 进 `pending_media`，在工具消息段后 flush 成独立 User 媒体消息（`media_message`，文案 `MEDIA_ATTACHMENT_TEXT`）。
  - Responses（`responses_sdk/projection.rs:357-365`）：收集进 `attachments`，包成 `Role::User` 媒体消息。
  - Anthropic Messages（`messages_sdk.rs:331-341` + `attach_image`）：push 进 `ToolResult.result.images` 附在对应工具结果上，Anthropic 原生 `tool_result` 支持 `image` block（不会被降级为 text）。
- **注意区分 `ToolOutputPayload.images`（`result.images`）与 `ContentPart::Image`**：`adapter/mod.rs:421-445` 的 `completion_report` 明确把 `result.images` 在 `Protocol::OpenAiChat | Protocol::OpenAiResponses` 标记为 `StructuredToolResult` **降级为 text（Downgraded）**！所以**跨四协议给模型传工具产出的图片，统一走 `Role::Tool` 消息里的 `ContentPart::Image` 部件，不要依赖 `ToolOutputPayload.images`**。
- `sdk_common.rs:26-35` 的 `stale_image_boundary`：找到最后一条普通 `Role::User`（`name.is_none()`，位于最后一条 assistant 之前）作为边界，`msg_index < boundary` 的旧工具图片像素会被自动剥离并附 `STALE_IMAGE_STUB`（`"[image removed from replay to save context — it was visible when produced; call read_image again if you need the pixels]"`）。这对手机端 PDF 页图极有利：**当前回合内的多轮工具调用都能看图，用户发下一轮问题时旧页图像素自动释放，token 与流量不滚雪球**。

> **移动端 `context/` 媒体投影定稿（同时解决发现 2 与发现 3）**：
> - **持久层**：`context_entries` 存 `Message` 时，图片用 `ContentPart::ImageRef { sha256, mime_type, bytes_len }` 作为**纯本地引用占位**（`sha256` 指向 mobile 自己的 CAS BlobStore），并在同事务写 `content_refs` 索引表。base64 永不落 SQLite。
> - **出站水合（`context/` 负责，`gateway/` 发请求前硬断言）**：
>   1. **`Role::Tool` 消息**：把 `ImageRef` 从 mobile CAS 读字节、按像素/字节预算降采样后替换为 **`ContentPart::Image { mime_type, data }`** → 四协议自动上图，且下一轮用户发言后由 `qaqh-llm` 内置 stale 机制自动剥离像素。若该 blob 缺失或超单请求图像总预算，**替换为明确文本 `ContentPart::Text`（说明某图不可用/已省略及重新调用工具的方法）并记录告警事件**，绝不静默丢图不留痕。
>   2. **`Role::User` 消息里的用户图片**：也水合成 `ContentPart::Image`（降采样后），同时 Session Actor 在内存按**完全相同的遍历顺序**生成 `image_index -> (sha256, mime_type)` 映射表（每次请求组装时重建，存于 Session Actor 内，不用全局静态）。`qaqh-llm` 自动把 User 图投影成 `call read_image(image_index=i)`，模型调用 mobile 本地 R0 工具 `read_image(image_index: u64)` 时，该工具把对应图片转成 `Role::Tool` 消息里的 `ContentPart::Image` 返回像素。由于 `read_image` 结果在 `Role::Tool` 里，下一轮也会被 `stale_image_boundary` 正确回收。
>   3. **防漂移契约测试 + 出站断言**：写一个 loopback SSE 捕获测试，分别跑四种 `ProviderKind`，断言抓包 JSON 里出现的所有 `Image #i` 下标集合与 Actor 构建的 `image_index` 映射完全一致（上游若改投影规则立即红测暴露）；并在交给 `qaqh-llm` 前 `debug_assert!` + 运行期检查 **`messages` 中 `ContentPart::ImageRef` 计数 == 0**，发现残留直接返回 `CoreError::UnresolvedMediaRef` 失败关闭，绝不交给底层碰 `image_store`。
> - 非视觉模型（`supports_vision == false`，由 `ProbedModel.image_input` 或设置确定）：工具面直接**不注册/不暴露** `read_image`、`render_pdf_page`（参照桌面 `tool_surface.rs` 按能力过滤工具面的思想）；用户发图时明确提示“当前模型不支持图像输入，请切换视觉模型”，PDF 仍可用文本层工具阅读；扫描件无文本层时工具返回 `vision_required` 结构化错误。

#### 发现 4：取消机制是 `Arc<AtomicBool>`，桌面 `provider_job.rs` 取消后还会 `job.await` 等收尾——移动端必须改为立即 `drop` future

- `chat_stream` 签名（`lib.rs:97-107`）第 8 个参数是 `cancel: Option<&Arc<AtomicBool>>`，不是 `CancellationToken`。
- 桌面 `provider_job.rs:173-210` 的做法是：建 `Arc<AtomicBool>`，`tokio::select!` 监听 `watch::Receiver<bool>` 变化后 `cancel_flag.store(true)` 然后 **`break` 出循环，随后在 `None => job.await`（第 209 行）继续 `await` 整个 `stream_once` 任务直到它自己退出**！如果底层 HTTP 流正处于阻塞读取且未及时检查 `AtomicBool`，用户点“停止”后回合可能迟迟不结束。
- **`qaqh-llm` 里存在三套取消类型**：`qaqh_llm::CancellationToken`（`cancel.rs`，基于 `tokio::sync::watch`，有异步 `cancelled().await`）、`qaqh_tool_core::tool_api::CancellationToken`（自写 Waker 列表 + AtomicBool）、以及裸 `Arc<AtomicBool>`。
- **移动端 `gateway/stream.rs` 定稿**：
  - core 内部统一只用 `qaqh_llm::CancellationToken` 作为回合/工具取消令牌（公开、watch 异步唤醒）。
  - 调 `chat_stream` 时桥接一个专属 `Arc<AtomicBool>`（同时 spawn 一个小监听 `cancel_token.cancelled().await` 后 `flag.store(true)` 的任务，或直接周期读取处检查），外层用 `tokio::select! { biased; res = &mut job => ..., _ = cancel_token.cancelled() => ... , _ = watchdog ... => ... }`。
  - **取消分支一旦触发，立即 `drop(job)`**（drop `Pin<Box<dyn Future>>` 会立刻析构内部 reqwest future、关闭底层流与 HTTP 连接），**绝不 `job.await` 等它自然收尾**；然后给已落盘的未完成部分如实记 `Cancelled`。
  - 写红→绿测试：mock SSE server 发一个 chunk 后永久挂起不发数据也不关连接，调 `cancel()`，断言 core 在 **≤200ms** 内把回合 settle 为 `Cancelled` 且释放了后台任务句柄。

#### 发现 5：`chat_stream` 内部硬编码 `roomy_response_limits()` 与 2 小时总超时；公开可调的是 `ProviderConfig.retry`

- `sdk_common.rs` 的 `roomy_response_limits()` 实测为：`max_body_bytes = 64 MiB`、`max_stream_events = 131_072`、`max_sse_line_bytes = 16 MiB`、`max_sse_event_bytes = 32 MiB`、`max_tool_argument_bytes = 4 MiB`、**`retain_raw = true`**。`chat_sdk.rs:365-367` 把它和 `REQUEST_TOTAL_TIMEOUT = Duration::from_secs(2 * 60 * 60)`（**2 小时**）写死进 `build_options`。
- 对手机端来说：2 小时总超时太长（移动网络切基站/断网重连易挂死）；32 MiB 单 SSE 事件上限与 `retain_raw = true` 在低端机上偏大。
- **公开可用的调节旋钮（零改 `qaqh-llm` 即可用）**：
  - `ProviderConfig.retry: Option<RetrySpec>`（`gateway.rs:235` 公开字段）：`chat_sdk.rs:725` 等处执行 `GateRetryPolicy::from_spec(provider.retry.as_ref())`，`RetrySpec { max_retries, base_delay_secs, max_delay_secs, idle_timeout_secs }` 可设置 **`idle_timeout_secs`**（如 `90` 秒）和重试退避。
  - `gateway/stream.rs` 外层再叠加：① 单次模型调用墙钟上限 `tokio::time::timeout`（默认如 10 分钟可配，压缩摘要调用 2 分钟）；② `select!` 重置式无事件看门狗；③ 取消令牌立即 `drop`；④ 累计接收字节观察计数超过移动端硬预算（如 32 MiB）主动触发 `drop(job)` 判 `StreamProtocol` 失败。
- **建议的上游非破坏小增强（列入 §12 拍板项 P-2，与 §G TLS 同一 PR 最省事）**：在 `qaqh-llm` 新增公开 `chat_stream_with_options(..., options: &RequestOptions, on_event)`，允许调用方覆盖 `response_limits`/`timeout`/`idle_timeout`/`cancellation`（默认参数完全保持现状，桌面 `chat_stream` 委托调用它行为零变化）。落地后移动端传入收紧的移动端 `RequestOptions`（如 `max_body_bytes = 16 MiB`、`max_sse_event_bytes = 8 MiB`、`max_tool_argument_bytes = 512 KiB`、`retain_raw = false`、`cancellation = Some(token)`），并删掉外层临时字节计数兜底。它是单一演进的纯增量接口，不是长期并存的双栈 shim。

#### 发现 6：`ProviderConfig` 构造含多字段；`user_id` 参数会作为 prompt cache key 发出；`probe_models` 返回值对移动视觉档案很有用

- 构造 `ProviderConfig` 用公开构造函数 `ProviderConfig::chat(base_url, api_key, model, user_id_mode, chat_path, thinking_mode, cache_field, supports_thinking, do_sample)`、`::messages(...)`、`::responses(...)`、`::gemini(...)`（`gateway.rs:341` 起），再用 `with_auth_header`（如 Azure `api-key` 自定义头）、`with_stream_usage(true)`、`with_retry(Some(RetrySpec))` 链式配置，避免手填 40 个字段出错。
- `chat_stream` 的 `user_id: Option<String>` 会被桌面 `provider_job.rs:167-172` 用作 Responses `prompt_cache_key`。移动端为了**最小化向第三方发送可关联设备/会话标识**：默认传 `user_id = None`（若未来实测某供应商路由缓存强依赖，再按安装级随机非身份标识开启，默认最小披露）。
- BYOK“测试连接并拉取模型”用公开 `probe_models(base_url, wire: Wire, api_key, custom_headers: &BTreeMap<String, String>) -> Result<Vec<ProbedModel>, String>`。返回的 `ProbedModel` 字段（`models_probe.rs` 实测）非常契合移动模型档案：
  - `context_window: Option<u32>` → 上下文压缩阈值计算依据（缺省时让用户在设置里手填或用保守默认如 32k）；
  - `max_output_tokens: Option<u32>` → `max_tokens` 上限约束；
  - `image_input: Option<bool>` → 是否暴露 `read_image`/`render_pdf_page` 视觉工具；
  - `tool_calls: Option<bool>` → 若模型明确不支持工具调用，在设置页提示用户该模型只能纯对话（工具循环禁用，R0–R3 只针对工具调用）；
  - `reasoning: Option<bool>`、`reasoning_levels: Vec<String>`、`default_reasoning_effort` → 设置页推理强度选项按 `reasoning_levels` 渲染，不硬编码桌面六档梯子。

---

## 3. 目标 crate 定位、目录拓扑与运行时总览

### 3.1 在移动端总体拓扑中的位置

```text
┌────────────────────────────────────────────────────────────────────┐
│ qaqh-mobile-ui-gpui（两端共享 GPUI 视图层；不在本次后端核心 PR 内）     │
│  只调 qaqh-mobile-core 的 api::MobileCore（纯 Rust 命令 + 快照/事件流）│
└──────────────────────────────┬─────────────────────────────────────┘
                               │ 纯 Rust 同进程（无 NAPI/UniFFI/JSON 桥）
┌──────────────────────────────▼─────────────────────────────────────┐
│ qaqh-mobile-core（本次设计的全部范围；#![forbid(unsafe_code)]）         │
│  api        ：MobileCore 门面、命令入口、事件订阅、生命周期入口         │
│  domain     ：本地 DTO、RichBlock AST、ToolSpec 元数据、错误码          │
│  session    ：Session Actor（单任务串行）、回合循环、输入队列、事件合帧  │
│  gateway    ：基于 qaqh-llm 的流式调用封装、取消/看门狗、BYOK 模型档案  │
│  context    ：模型历史组装、Blob 媒体水合、预算水位与压缩水位线         │
│  tools      ：强类型工具注册表/运行时、并发与模态单飞、输出预算外置     │
│  fs         ：移动 VFS 虚拟挂载、沙箱文件、外部句柄、配额与原子写       │
│  perm       ：R0–R3 审批状态机、Grant 账本、OS 能力状态机与租约         │
│  docs       ：PDF/DOCX/表格/文本/图片管道（导入即沙箱化、限解压预算）   │
│  store      ：rusqlite 0.44 专用线程存储、CAS Blob、迁移与崩溃恢复     │
│  platform   ：PlatformBridge 系统能力 trait 族（唯一 OS 出口）          │
└─────────────┬─────────────────────────────────────┬────────────────┘
              │ path 依赖（ADR §B.7 白名单）           │ trait 异步调用（同进程）
┌─────────────▼─────────────────┐     ┌──────────────▼────────────────────┐
│ 跨 workspace 复用基础设施      │     │ 两端薄宿主 crate（不在本次范围）    │
│ qaqh-llm / config-schema /    │     │ Android: jni 0.22 → Kotlin 系统桥  │
│ tool-core（仅白名单子集）      │     │ OHOS: napi-ohos 1.2 → ArkTS 桥模块 │
└───────────────────────────────┘     └───────────────────────────────────┘
```

### 3.2 `mobile/` workspace 与空壳处理建议

- 磁盘上空目录 `mobile/mobile-core/` 是旧树删除残留，**建议直接删除该空目录**，严格采用 ADR 规定的 `mobile/crates/qaqh-mobile-core`，避免两套路径心智。
- `mobile/Cargo.toml`（第 6 个 workspace）：
  - `resolver = "2"`，`[workspace.package] version = "27.18.0"`（与 `core` 实时对齐）、`edition = "2024"`、`license = "MIT OR Apache-2.0"`。
  - `[workspace.dependencies]` 声明：
    - `qaqh-llm = { path = "../core/crates/qaqh-llm" }`
    - `qaqh-config-schema = { path = "../core/crates/qaqh-config-schema" }`
    - `qaqh-tool-core = { path = "../core/crates/qaqh-tool-core" }`
    - 外部依赖统一在这里写**精确 `=x.y.z`**（实施时按 ADR §J.30 算法在线核对 `max_stable_version` 后锁定，禁止 `-rc/-beta`），crate 内一律 `xxx.workspace = true`。
  - `mobile/.cargo/config.toml`：`[env] RUST_TEST_THREADS = "1"`。
  - **关于首批 `members` 的说明**：ADR Phase 0-A 清单写“首批只含三个真实 crate 目录：`qaqh-mobile-core`、`qaqh-mobile-ui-gpui`、`qaqh-mobile-android`”。既然你明确“当前主要只做后端核心”，建议后端先行 PR **只放真实落地的 `crates/qaqh-mobile-core` 进 `members`**（绝不建空壳 UI/Android crate 凑数，遵循 ADR 自己“禁止预建空壳 crate”的原则），GPUI 两 crate 由各自实现有真实代码的同一 PR 追加成员。此微调需 Owner 点头（见 §12 P-1）。
- 提交 `mobile/Cargo.lock`（ADR §B.5），所有 `check`/`test` 传 `--locked`（ADR-0093）。
- 同步 `scripts/bump-version.py`（`MANIFESTS` 追加 `(ROOT / "mobile" / "Cargo.toml", "[workspace.package]")`、`LOCK_DIRS` 追加 `"mobile"`）、`justfile` 注释与 `AGENTS.md` 5→6 描述（Android 与鸿蒙的版本写入可在各端壳工程落地时补齐；后端先行 PR 至少先完成 Cargo 侧 6-workspace 支持且不破坏现有 5 端）。
- 每次 `cargo` 前运行 `scripts/cargo-guard.ps1`（Windows 无 `bash` 环境时按 CI 规则执行等价检查）。

### 3.3 `qaqh-mobile-core` 目录树与单文件预算（全部 ≤580 行，满足 `gate-10`）

```text
mobile/crates/qaqh-mobile-core/
  Cargo.toml
  src/
    lib.rs                    # 模块声明与公开门面 re-export；#![forbid(unsafe_code)]（<120 行）
    error.rs                  # CoreError（thiserror 强类型枚举 + 稳定 code() 字符串）（<260 行）
    config.rs                 # CoreConfig、MobilePaths（显式注入 files_dir/cache_dir）与配额默认值（<220 行）
    time.rs                   # unix_now_ms() 等纯函数时间工具（<60 行）
    api/
      mod.rs                  # MobileCore 根句柄：tokio Runtime 持有、StoreHandle、ToolRegistry、Bridge、SessionRegistry（<380 行）
      command.rs              # 会话/回合/审批/导入导出/设置命令入口（Handle::spawn + channel 回执，UI 无需 block_on）（<520 行）
      event.rs                # CoreEvent、SessionDelta、DeliveryClass、Subscription（<300 行）
      lifecycle.rs            # on_foreground / on_background / on_lock / on_resume 生命周期入口（<180 行）
    domain/
      ids.rs                  # SessionId/TurnId/BlockId/ApprovalId/DocumentId/ExternalHandleId 等校验 newtype（<240 行）
      session.rs              # SessionMeta、TurnStatus、TurnView、SessionSummaryView、QueuedInputView（<260 行）
      block.rs                # TimelineBlock、RichBlock AST（段落/标题/列表/代码块/表格/图片引用/文本样式）（<460 行）
      tool_card.rs            # ToolCardView、ToolArtifact、ApprovalCardView、GrantOfferView（<380 行）
      document.rs             # DocumentAsset、DocKind、DocChunkView、ImportProgressView（<280 行）
      tool.rs                 # RiskTier(R0..R3)、ToolConcurrency、ToolOutcome、TokenUsageView（避开 UsageInfo）（<240 行）
      media.rs                # ImageAttachmentRef、BlobDescriptor（<120 行）
    platform/
      mod.rs                  # pub trait PlatformBridge 组合 trait + 空 blanket impl（<120 行）
      storage.rs              # Picker、外部源读取/目标写入流式契约、可用存储查询、文件 stat（<360 行）
      secret.rs               # SecretVault 子 trait（put/get/delete/has）（<140 行）
      permission.rs           # OsCapabilityKind、OsCapabilityState、权限检查/请求/设置深链契约（<260 行）
      intent.rs               # 系统分享、URL 白名单打开、系统日历插入（预留 R2 闭环）、通知、生物识别确认（<300 行）
      background.rs           # 系统允许的真实长任务包裹（鸿蒙 ContinuousTask 等）与前台/锁屏状态回调注册（<180 行）
      mock.rs                 # #[cfg(test)] 或 test-support feature 下的可编程 MockPlatformBridge（脚本响应/故障注入/调用记录）（<500 行）
    store/
      mod.rs                  # StoreHandle（专用 SQLite 线程 + mpsc 命令通道 + oneshot 回执）（<340 行）
      schema.rs               # DDL 常量（<320 行）
      migrate.rs              # PRAGMA user_version 事务迁移与过高版本拒开（<180 行）
      sessions.rs             # 会话元数据 CRUD、epoch/ord 分配（<380 行）
      context.rs              # context_entries 追加、compaction 水位、同事务 timeline_blocks 投影、崩溃修复（<540 行）
      pages.rs                # before_ord + epoch 分页、尾窗快照查询（<280 行）
      approvals.rs            # approvals 表 Pending/Resolved 先落盘与恢复扫描（<360 行）
      documents.rs            # DocumentAsset 与 doc_chunks 读写（<380 行）
      blobs.rs                # CAS 原始字节流式写入、sha256 校验、分桶落盘、content_refs 引用 GC、临时文件清扫（<500 行）
      audit.rs                # 授权与 OS 能力变更审计日志（脱敏）（<200 行）
    fs/
      mod.rs                  # MobileFs 门面（内部组合 store/blobs + PlatformBridge）（<260 行）
      vpath.rs                # VirtualPath 解析/规范化/拒绝规则（纯函数，全量单测）（<340 行）
      mount.rs                # 3 个虚拟挂载根 → HostRoot 内部映射与物理根包含关系校验（<260 行）
      sandbox.rs              # 沙箱原子读写、symlink 拒绝、读窗口、expected_sha256 乐观锁、配额预检（<520 行）
      external.rs             # 外部 URI 句柄登记与解析（模型不见裸 URI）（<300 行）
      diff.rs                 # similar 生成审批预览 diff（有界）（<160 行）
    perm/
      mod.rs                  # PermissionEngine 门面（<180 行）
      risk.rs                 # ActionPlan（从 typed params 纯函数派生风险/对象/后果/所需 OS 能力/Grant 粒度）（<300 行）
      grant.rs                # ApprovalScope(Once/Session)、GrantKey、GrantStore（Session 内存账本）、effective_answer（<420 行）
      gate.rs                 # 裁决状态机：预检 → Grant 命中 → 审批挂起（超时/取消/生命周期）→ ExecutionTicket（<520 行）
      os_cap.rs               # 平面 B：OS 能力检查/申请/设置页挂起闭环/CapabilityLease 租约与吊销（<480 行）
      url_guard.rs            # URL scheme/host 白名单解析防钓鱼（https only，拒 javascript:/file:/userinfo 伪装）（<200 行）
    tools/
      mod.rs                  # ToolRegistry（初始化一次冻结的不可变注册表，拒绝重名）（<240 行）
      runtime.rs              # Tool<P> trait、类型擦除适配、参数解析、审批门调用、超时取消包装（<520 行）
      batch.rs                # 批次调度：R0 只读有界并行、R1/R2/R3 串行、全局模态单飞互斥（<360 行）
      budget.rs               # UTF-8 安全截断、行列/字节预算、超限写 CAS 返回引用回执（<320 行）
      commit.rs               # 两阶段暂存与原子提交辅助（取消/超时半成品清理约定）（<200 行）
      builtin/
        mod.rs                # 首期工具清单注册（只注册已实现工具）（<120 行）
        doc_tools.rs          # list_documents / get_document_info / search_doc_text / read_doc_chunk（R0）（<520 行）
        pdf_tools.rs          # render_pdf_page（R0 视觉，按模型能力条件暴露）（<300 行）
        fs_read_tools.rs      # fs_list / fs_read / fs_stat / fs_search（R0）（<500 行）
        fs_write_tools.rs     # fs_write / fs_edit / fs_mkdir / fs_delete（R1；delete 强制 Once）（<520 行）
        export_tools.rs       # export_document / export_file（Save Picker 系统闭环）/ share_file（分享面板闭环）（<480 行）
        intent_tools.rs       # open_url（https 白名单 + 内核 Once 审批卡）（<240 行）
        image_tools.rs        # read_image(image_index)（R0 视觉，配合 qaqh-llm 占位契约）（<280 行）
        calc_tools.rs         # text_transform（base64/hex/urlencode 编码转换、哈希、统计字数等纯计算 R0，无脚本 eval）（<260 行）
    docs/
      mod.rs                  # DocumentPipeline 门面（<200 行）
      ingest.rs               # 流式导入沙箱化、sha256、100 MiB 上限、魔数嗅探、DocumentAsset 登记、懒解析触发（<500 行）
      sniff.rs                # 文件魔数与编码探测（PDF/ZIP-OOXML/纯文本/图片，拒 .docm 与损坏包）（<260 行）
      pdf.rs                  # lopdf extract_text_with_limit 分页文本 + hayro 页渲染 RGBA→限像素编码入 CAS（spawn_blocking）（<500 行）
      docx.rs                 # 薄 OOXML 读（段落/标题/列表/表格）与写（最小标准包）；zip 预算 + XML 深度/节点上限 + 拒 DOCTYPE（<540 行）
      sheet.rs                # calamine 按 sheet 分块转 Markdown 表（行列上限）（<380 行）
      text_image.rs           # 文本 BOM/编码有界读取；图片像素上限解码与最长边降采样（<380 行）
      search.rs               # doc_chunks 上的有界全文检索（SQLite FTS5 若可用则建索引，否则 Rust grep-regex 分块扫描——首选用纯 Rust 分块扫描 + 偏移命中，零 SQLite 编译 flag 不确定性）（<340 行）
    gateway/
      mod.rs                  # ModelGateway：ProviderConfig 构造（临时注入 Key）、模型档案解析（<380 行）
      stream.rs               # chat_stream 包装：select! 取消立即 drop、墙钟 timeout、看门狗、事件转译（<500 行）
      retry.rs                # 重试判定（ErrorKind::is_retryable、parse_retry_after、未产生不可撤回输出才重试）（<240 行）
      catalog.rs              # BYOK 非密模型档案 CRUD + probe_models 自检包装 + 视觉/工具能力档案（<380 行）
    context/
      mod.rs                  # ContextAssembler：读取水位线后活动条目 → 压缩摘要 → 媒体水合 → 出站零 ImageRef 断言（<520 行）
      compact.rs              # 预算水位计算（Actor 内 usage 读数，非 thread_local）+ 摘要压缩触发与原子水位推进（<380 行）
      budget.rs               # 无 usage 时的保守 token 估算兜底、文档分块预算策略（<180 行）
    session/
      mod.rs                  # SessionRegistry（Mutex<HashMap<...>> 仅护查表不跨 await）与闲置策略（<260 行）
      actor.rs                # SessionActor 单任务循环、命令分发、输入队列、审批挂起表、回合预算闸（<560 行）
      turn.rs                 # 单回合 agentic loop（模型轮次 → 工具批次 → ToolResult 补齐 → 终态落库）（<540 行）
      hub.rs                  # seq 分配、内存有界 ReplayRing（纯本地类型）、16–33ms 合帧、慢订阅者 SnapshotRequired（<500 行）
      snapshot.rs             # 快照组装与游标对齐（<260 行）
```

### 3.4 `qaqh-mobile-core` 直接依赖清单与 Cargo 层面防污染

**允许的直接依赖**（全部经 `[workspace.dependencies]` 精确锁 stable，实施时按 `max_stable_version` 核对版本号）：
- 跨 workspace：`qaqh-llm`、`qaqh-config-schema`、`qaqh-tool-core`（path + `workspace = true`）。
- 异步与并发：`tokio`（features 仅 `["rt-multi-thread", "sync", "time"]`；`macros` 放 dev-dependencies 用于 `#[tokio::test]`；**不开 `process`、不开 `fs`、不开 `net` server 用途 feature**）、`async-trait`（与 `qaqh-llm` 同源 `"0.1"` 最新 stable）。
- 序列化与 schema：`serde`（`derive`）、`serde_json`（仅本地工具参数解析与 SQLite `payload_json`；移动端无跨进程 JSON 线缆，不违反 RingingV3 `qaqh-protocol` 禁 JSON 条款）、`schemars`（`"1"` 最新 stable，与 `qaqh-tool-core` 保持单版本）、`thiserror`（`"2"` 最新 stable）。
- 存储与哈希：`rusqlite`（`=0.44.0`, `default-features = false`, `features = ["bundled"]`）、`sha2`（与 `core` workspace 同主版本最新 stable，避免 `sha2` 双版本）、`hex`（与 `core` 同主版本）、`base64`（与 `core` 同主版本最新 stable，用于出站图片 base64 编码）、`ulid`（与 `core` 同主版本最新 stable，`monotonic` 特性按需）。
- 文本搜索/diff/URL 校验（纯 Rust，零进程/零网络副作用）：`grep-searcher`、`grep-regex`（或仅 `regex` + 自写有界滑窗；若要行号/编码语义与桌面一致可直接用 `grep-searcher`/`grep-regex`/`globset` 三个纯 Rust 库，版本与 `qaqh-tool-fs` 对齐主版本最新 stable）、`similar`（与 `qaqh-tool-fs` 同主版本最新 stable，`text` feature）、`url`（最新 stable，仅用于 `https` URL 严格解析校验）。
- 文档与图像（ADR §E.19 锁定精确版本）：`lopdf = "=0.48.0"`（`default-features = false`）、`hayro = "=0.10.0"`、`zip = { version = "=9.10.1", default-features = false, features = ["deflate"] }`、`quick-xml = { version = "=0.43.0", default-features = false }`、`calamine = { version = "=0.41.0", default-features = false }`、`image`（与 `qaqh-tool-fs` 同 `0.25` 主版本最新 stable，`default-features = false, features = ["jpeg", "png", "webp"]`，禁用默认全格式解码器减包体积与攻击面）。
- 其他：`log`（与 `core` 一致 `"0.4"` 最新 stable；core **只发日志不初始化 logger**，由宿主入口初始化 `android_logger`/hilog 桥）、`zeroize`（最新 stable `=1.x`，用于擦除临时 Key 缓冲）。
- dev-dependencies（仅测试）：`tempfile`（与 `core` 同主版本）、`tokio`（追加 `macros`, `test-util` —— `test-util` 支持 `start_paused = true` 虚拟时间推进超时测试，毫秒级跑完审批超时/心跳用例）、`tiny_http`（与 `qaqh-llm` dev-deps 一致的 `0.12` 最新 stable，用于宿主测试在 `127.0.0.1:0` 临时端口起模拟 SSE 响应服务——**只在 `cargo test` 宿主进程内存在，绝不在产品代码中 bind 任何监听端口**）。

**明确不声明的直接依赖**（用 Cargo 依赖图从物理上防呆）：
- `reqwest`（模型网络全走 `qaqh-llm`；工具集首期无通用 `web_fetch`，如未来加联网抓取工具须另立 ADR 并复用 `qaqh-llm` 同一 TLS client 工厂）。
- `tokio` 的 `process`/`fs` feature 滥用（本地沙箱文件 IO 走 `std::fs` 包在 `spawn_blocking` 或 store/fs 专用工作线程上，文件体量小且有界，不开 `tokio::fs` 大量伪异步线程池任务）。
- `gpui`/`gpui-mobile`/`gpui-ohos`、`napi*`、`uniffi*`、`jni`、`android-*`、`ohos-*`（全部只允许在宿主 crate）。
- 全部 §2.1 列为“禁止链接”的桌面 crate。

### 3.5 跨 executor 调用纪律（核心红线，决定 GPUI 不卡帧、不死锁）

GPUI 的 `Application::run` 在平台原生 UI 事件循环上跑自己的 executor（OHOS 侧还是 `smol` 系 `OhosDispatcher`），**不是** tokio runtime。因此制定 4 条铁律：

1. **UI → core 命令不返回 tokio 专属 future 给 UI 执行**：`MobileCore` 暴露普通同步方法（非 `async fn`，内部用 `self.tokio_handle.spawn(async move { ... })` 派发到 core 的 tokio runtime），需要返回结果给 UI 时返回 `tokio::sync::oneshot::Receiver<T>`（它实现了标准 `Future`，被 GPUI `cx.spawn` await 时仅靠 waker 唤醒，**不要求调用方处于 tokio runtime 上下文**，因此可跨 executor 安全 await）。UI 也可以用 fire-and-forget 命令 + 订阅事件流拿结果。
2. **禁止在 GPUI 线程出现 `block_on` / `Runtime::block_on` / 阻塞 `recv()`**：写一条静态 grep 门禁扫描 `mobile/crates` 生产代码禁 `block_on` 字样（测试代码 `#[test]` 内 `Runtime::block_on` 除外，推荐测试统一用 `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]`）。
3. **core → UI 事件通过 channel 推给 GPUI 订阅任务**：GPUI 侧在 `cx.spawn` 里循环 `subscription.recv().await`（`tokio::sync::mpsc` 的 `Receiver` 在非 tokio executor 上 poll 同样只靠 waker，不调用 `tokio::time`/`io` 就能跨 executor await——不过为彻底规避 executor 亲和性疑问，推荐订阅 API 返回基于 `futures_channel::mpsc` 或标准库通道桥的 `async fn next_event(&mut self) -> Option<CoreEvent>` 内部封装，外部不接触 tokio 类型）。core 内部 `SessionActor` 往订阅队列推送一律用 **`try_send`（非阻塞）**，绝不在 Actor 内 `send().await` 等慢 UI 消费（防 Actor 被卡死连带工具/取消停摆，详见 §4.4 慢消费者策略）。
4. **CPU/阻塞型任务显式隔离**：
   - SQLite：专属单 OS 线程（`qaqh-store-sqlite`）+ 有界命令队列，所有 `rusqlite::Connection` 只在这一个线程内创建、使用、析构（`Connection: Send` 但 `!Sync`，单线程持有最干净，零 `Mutex<Connection>` 锁竞争与 poisoning）。
   - PDF 解析/页渲染（lopdf/hayro）、DOCX zip/XML 解析、表格解析、图片缩放编码：统一 `tokio::task::spawn_blocking`（并设并发上限信号量，例如文档解析全局并发 ≤2，防止用户一次选 20 个 PDF 时同时解压把 4GB 内存手机打爆 OOM）。渲染/解析函数内部无 tokio 依赖，天然可同步单测。

---

## 4. 领域模型、会话 Actor、事件流与存储（`domain/` `session/` `store/` `context/`）

### 4.1 本地领域类型（无 `qaqh-protocol` 领域 DTO 依赖、无版本后缀、零 alias）

```rust
// domain/tool.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier { R0, R1, R2, R3 }

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope { Once, Session } // 刻意不设 Persistent，见 §7

// domain/block.rs —— 给 GPUI 视图直接消费的结构化 AST（纯 Rust，不 import gpui）
pub enum RichBlock {
    Paragraph { spans: Vec<InlineSpan> },
    Heading { level: u8, spans: Vec<InlineSpan> },
    BulletList { items: Vec<Vec<InlineSpan>> },
    CodeBlock { language: Option<String>, code: String, copyable: bool },
    Table { headers: Vec<String>, rows: Vec<Vec<String>>, truncated_rows: bool },
    Image { blob_sha256: String, mime_type: String, width: u32, height: u32 },
}

// 单条时间线块（UI 唯一业务事实来源；前端只保留滚动/折叠等纯视觉状态）
pub struct TimelineBlock {
    pub block_id: BlockId,
    pub turn_id: Option<TurnId>,
    pub ord: u64,                 // 会话内严格单调，仅由 store 事务分配
    pub kind: TimelineBlockKind,  // User / AssistantText / Reasoning / ToolCard / Approval / Notice / CompactionSummary / Error
    pub content: RichBlockContent,// 各 kind 对应的强类型载荷（含工具卡、审批卡结构）
    pub created_at_ms: i64,
}
```

- 消息给模型用时，直接使用 `qaqh_tool_core::model::Message` / `ContentPart`（不自建第二套模型消息结构，避免 ADR-0092 里的“视图块 ↔ 模型消息双向转换”损耗）。
- `TimelineBlock` 是**持久化 + 快照/UI 消费**的领域对象；它不是发给模型的对象。`RichBlock` 的 Markdown 解析成 AST 在 core 内完成（评估报告 §6 第 4 条明确推荐：core 输出结构化 AST，GPUI 只画段落/标题/列表/代码块/简单表格）。Markdown 解析器可选纯 Rust 成熟库 `pulldown-cmark`（最新 stable 精确锁，需 Owner 确认加入直接依赖表；不引库也可首期先做行级轻量块解析器——推荐 `pulldown-cmark` 默认关所有默认 feature 仅取纯文本解析，体积小、纯 Rust 无 unsafe 风险低）。

### 4.2 会话与回合模型（无抢占席位、输入队列串行）

- **单会话单写者（Actor）**：每个打开的会话对应一个 `SessionActor` tokio 任务，独占该会话的运行时状态（当前回合句柄、`CancellationToken`、输入队列、`GrantStore`、待审批表、上一回合 token 用量、事件 `seq`/`epoch`、待发送合帧缓冲）。所有状态修改只发生在这一个任务里，**无锁竞态、无多客户端抢写**。
- **永不出现驾驶权抢占语义**（遵守 ADR-0048，代码标识符/注释里也不出现被静态门禁 grep 的禁用词）：任何订阅 UI 都是平权的只读视图 + 命令发送者，最后一个写的命令按到达 Actor 邮箱顺序串行处理。
- **回合并发规则**：
  - 一个会话同一时刻**最多一个活动回合**（模型流 + 工具循环）。理由：BYOK 手机端模型推理按 token 计费、工具审批与系统 Picker 都是单屏交互，多回合并发只会制造审批交叉与上下文分叉。
  - `send_prompt` 在回合进行中到达时进入 **`queued_inputs` 有界队列**（默认上限 32 条，满则返回明确 `QueueFull` 错误给 UI 提示用户，不无限吃内存）。回合正常结束后 Actor 自动按 FIFO 取出队首继续跑；用户可通过 `cancel_queued_input(input_id)` / `clear_input_queue()` 管理队列。
  - 若用户想立即改变方向：调 `cancel_turn()`（取消当前模型流/工具/待审批）后再发新消息（UI 可把“停止并发送新指令”组合成这两个原子命令顺序，core 提供 `interrupt_and_send(text, attachments)` 便利入口，内部顺序执行 cancel → 等待回合 settle → 入队，不引入“回合中强行往模型上下文塞插话”的复杂 steering 分叉）。
- **回合预算闸（防模型死循环烧手机流量/电量）**（桌面 `quota_ledger.rs` 思想精简到单回合）：
  - `max_model_rounds_per_turn`：默认 `24` 次模型往返/回合（可在 `CoreConfig` 调整）。
  - `max_turn_wall_time`：默认 `30` 分钟墙钟上限（超时走 `cancel` 同一结算路径，如实标 `Failed{ timeout }`）。
  - `max_turn_tool_calls`：默认 `64` 次工具调用/回合。
  - 触发任一上限：不再发起下一轮模型请求，给当前未完成工具补终态 `Cancelled` 结果，写一条 `Notice` 块说明触发上限原因，回合落终态 `Cancelled`（原因 `budget_exceeded`）。预算事实写入 `turns` 表，重启后可审计。

### 4.3 回合执行循环（`session/turn.rs`）

```text
 开始回合（turn 落库 Running，同事务写 user TimelineBlock + user context_entry）
     │
     ▼
 ┌─► ContextAssembler::build_for_turn（从 context_entries 水位线取活动窗口，媒体水合，断言零 ImageRef）
 │   │
 │   ▼
 │   gateway::stream_once（qaqh_llm::chat_stream；select! 监听取消/看门狗/墙钟）
 │     ├─ ContentDelta / ReasoningDelta → Actor 合帧缓冲（16–33ms flush，Replaceable）
 │     ├─ ToolCallProgress → UI 工具参数流式预览（合帧，Replaceable；不用于执行）
 │     ├─ Done { raw_message, usage, stop_reason } ──► 持久化权威 assistant Message（context_entries）
 │     └─ Error / 取消 / 超时 ──► 结算未完成回合（不伪造 Completed）
 │   │
 │   ▼
 │   检查 stop_reason 与悬挂工具调用（ContentPart::is_hanging_tool_use）
 │     ├─ 无 ToolCall → 回合终态 Completed（usage 记账入库）→ 取下一 queued input 或空闲
 │     └─ 有 ToolCall → 先持久化含 ToolCall 的 assistant Message 已落库（上方已做），进入工具批次：
 │           对每个 ToolCall（batch 规则见 §8.2）：
 │             参数 serde 解析 + 参数 plan() 纯函数预检（路径合法性先验！）
 │               ├─ 非法参数/预检失败 → 直接生成结构化 ToolResult 错误（不弹审批）
 │               └─ PermissionEngine 裁决（§7）：
 │                    ├─ R0 或命中 Session Grant → 直接发 ExecutionTicket
 │                    ├─ 需内核审批 → 先落 approvals(Pending) → 发 Reliable ApprovalRequested 卡
 │                    │                 挂起等待（取消/超时/后台策略/UI 应答 select!）
 │                    └─ 需 OS 能力/系统 Picker → 走对应提权通道（§7.3/§7.4）
 │             执行工具（带超时 + CancellationToken）→ ToolOutcome（模型投影 + UI 富卡）
 │             一个 SQLite 事务内：写 ToolResult context_entry + 同事务投影 tool TimelineBlock
 │             若 turn 被取消/崩溃前重启：为每个已落库未结算 ToolCall 补写 Cancelled ToolResult
 └─◄ 所有 ToolResult 落盘后，回合未取消且未超预算 → 回到 ContextAssembler 进入下一轮模型调用
```

**关键不变量（落库顺序防悬挂）**：
- assistant `Message`（含 `ToolCall`）**先落库再执行任何工具**——这样进程在工具执行中途被杀时，重启扫描能从 `context_entries` 精确找出“有 ToolCall 但缺 ToolResult”的调用并补写 `Cancelled` 终态结果。反之若先执行副作用后落 ToolCall，进程被杀就会出现“外部副作用已发生但模型历史里从未发生过这次调用”的失忆，下一轮模型可能重复执行同一外部动作！这条顺序（**先记录意图，再执行副作用，最后落结果**）是移动端防重复副作用的核心 WAL 思想。
- 每回合结束时再核对一次 `context_entries` 末尾连续 ToolCall/ToolResult 配对完整；`gateway` 发请求前用 `qaqh_llm::normalize_with_options`（`MissingToolResultPolicy` / `OrphanToolResultPolicy` 公开配置）做兜底校验，任何异常先记日志并显式修复/拒绝，不让供应商返回 400 悬空 tool_call 错误。

### 4.4 快照 + `seq` 事件流：本地版 `Reliable`/`Replaceable` 与慢消费者策略

本地内存实现 ADR-0042 铁律 7 的体验内核（按 ADR-0106 §H.26 松口 2 豁免网络帧形式），**不使用 `qaqh_protocol` 的线缆类型**：

```rust
pub enum DeliveryClass { Reliable, Replaceable }

pub enum SessionEvent {
    // Reliable（绝不静默丢弃；丢了就触发快照重拉）
    TurnStarted { turn_id: TurnId },
    TurnSettled { turn_id: TurnId, status: TurnStatus, usage: Option<TokenUsageView> },
    ToolCallSettled { block: TimelineBlock },
    ApprovalRequested { card: ApprovalCardView },
    ApprovalResolved { approval_id: ApprovalId, outcome: ApprovalOutcomeView },
    QueueChanged { queued: Vec<QueuedInputView> },
    DocumentImported { doc: DocumentAssetView },
    NoticeAppended { block: TimelineBlock },
    // Replaceable（可用更新帧覆盖旧帧；下帧自带最新全量文本）
    BlockTextSnapshot { block_id: BlockId, text: std::sync::Arc<str>, is_reasoning: bool },
    ToolInputPreview { call_id: String, name: String, arguments_preview: std::sync::Arc<str> },
    ImportProgress { task_id: String, copied_bytes: u64, total_bytes: Option<u64> },
    // 订阅协议控制帧
    LaggedResyncRequired { epoch: u64, current_seq: u64 },
}
```

- **带 `seq` 与 `epoch` 的信封**：发往订阅者的信封统一为 `SequencedEvent { epoch: u64, seq: u64, class: DeliveryClass, event: SessionEvent }`，`seq` 在会话内严格单调递增（由 Actor 分配）。
- **16–33ms 合帧与顺序 flush**：Actor 循环用 `tokio::select!` 同时监听命令邮箱、在飞任务完成通知、取消与 `tokio::time::interval(25ms)`：
  - `BlockTextSnapshot` / `ToolInputPreview` / `ImportProgress` 在同一 `block_id`/`task_id` 上只保留最新一帧，25ms tick 合并发出（满足 ADR §C.14 的 16–33ms 预算）。
  - **顺序不变量**：在发出任何 `ToolCard`、`ApprovalRequested`、`TurnSettled` 等 `Reliable` 事件**之前**，先把未 flush 的文本合帧缓冲立即 flush 出去（吸收桌面 `provider_display.rs` `flush_text_before_tool` 的思想），保证 UI 看到的顺序与模型真实产生顺序严格一致。
- **`Replaceable` 载荷用 `Arc<str>` 携带“当前块最新全文”**：
  - 相比纯 append 差量，携带最新全文的 `Arc<str>` 有三个移动端优势：① 丢弃中间任意一帧都不丢字（下一帧自愈）；② 同一 tick 内合并只是把指针换成最新 `Arc`（零字符串拼接拷贝）；③ UI 乱序/跳帧后拿到的依然是对的最新文本。
- **慢订阅者（后台切走/卡顿的 GPUI 订阅）绝不拖死 SessionActor**：
  - 每个订阅者一个 `tokio::sync::mpsc::channel(256)` 有界队列，Actor 只 `try_send`。
  - `Replaceable` 事件 `try_send` 满：直接丢弃这一帧（反正下帧带最新全文），累计 `dropped_replaceable` 计数。
  - `Reliable` 事件 `try_send` 满（或订阅者已关闭）：**绝不在 Actor 里 `await` 阻塞发送**！将该订阅者标记 `lagged`，尝试用非阻塞方式投最后一帧 `LaggedResyncRequired`（投不进也没关系，直接关闭其 sender 通道，GPUI 侧 `recv()` 返回 `None` 即触发重新 `get_session_snapshot()` + `subscribe`）。
- **有界内存 `ReplayRing` + `since_seq` 对齐**（本地类型，吸收桌面 `qaqh-session/src/replay_ring.rs` 模式）：
  - 内存保留最近 `N` 条 `Reliable` 信封（例如条数上限 `512` **且**总字节估算上限 `2 MiB`，双上限任一超即淘汰队首，`VecDeque<Arc<SequencedEvent>>`）。
  - `subscribe_session(session_id, since_seq: Option<u64>)`：
    - `since_seq` 为 `None`：原子获取当前 Actor 状态 → 先登记订阅接收后续实时事件 → 返回当前尾窗快照与 `snapshot_seq`（调用方先消费快照，丢弃 `seq <= snapshot_seq` 的事件，应用 `seq > snapshot_seq` 事件——原子快照 + 增量重叠去重，绝无“读快照到订阅之间丢事件”窗口）。
    - `since_seq = Some(s)`：若 `s >= ring.oldest_seq - 1` 且 `epoch` 未变，直接从 ring 回放 `seq > s` 的 Reliable 事件（中间缺的 Replaceable 文本帧不影响正确性，因为后续快照或下帧全文自愈）；若 `s` 太旧已滑出 ring 或 `epoch` 不匹配，立即返回 `ResyncRequired` 让 UI 拉快照，不伪造增量连续性。
- **尾窗分页与游标**：
  - `get_session_snapshot(session_id, tail_limit: u32)`：返回最近 `tail_limit`（默认 60 块，上限 200）`TimelineBlock` + `current_epoch` + `next_cursor(before_ord = 尾窗最小 ord)` + `has_more` + 当前 `active_turn` / `pending_approvals`（**含进程重启恢复后仍有效的审批状态——正常重启后 Pending 已过期，只有当前进程活跃审批会出现在这里**）。
  - `get_blocks_page(session_id, before_ord: u64, limit: u32, expected_epoch: u64)`：先在一个 SQLite 读事务里比对 `sessions.current_epoch == expected_epoch`，不一致返回 `CoreError::StaleCursor { current_epoch }`（满足 Phase 1-A 红→绿要求）；一致则 `WHERE session_id=? AND ord < ? ORDER BY ord DESC LIMIT ?` 查询（**利用整数 ord 索引，不用字符串时间戳排序**）。

### 4.5 存储 `store/`：专用线程 + 表结构 + `user_version` 迁移

#### 线程与连接模型

- `StoreHandle` 内部 spawn 一个命名 OS 线程（`thread::Builder::new().name("qaqh-store-sqlite".into())`），线程启动时打开唯一的 `rusqlite::Connection` 并执行 PRAGMA 初始化。
- 外部通过 `mpsc`（tokio 有界 channel，容量如 256，配 `std::sync::mpsc` 或跨线程 bridge 到线程本地阻塞循环）发送强类型命令枚举 `StoreCmd`，每个命令携带 `tokio::sync::oneshot::Sender<Result<T, CoreError>>` 回执。
- 线程循环阻塞 `recv`（并在启动/关闭时排空队列后关闭 DB），事务用 `conn.transaction()` 原子提交。因为单线程独占连接：
  - 没有 `Mutex<Connection>` 锁竞争、没有跨 `.await` 持 std Mutex（core 全库杜绝 `.unwrap()`，锁 poisoning 场景也不存在）；
  - 事务顺序与 Actor 业务顺序严格一致；
  - 永不阻塞 tokio worker 线程。
- **PRAGMA**（连接打开时设置，写进测试断言）：
  - `journal_mode = WAL`（**DB 文件只能放内部存储 `files_dir`**，绝放外部 SD 卡或 `content://`，否则 WAL 共享内存 mmap 会出问题）；
  - `synchronous = FULL`（每次提交 fsync；我们的提交只发生在用户发消息、回合消息封口、工具结算、审批状态变更——**流式 token delta 不逐 token 写库**，所以提交频率极低（每秒几次以内），用 `FULL` 换来审批与授权记录掉电不丢非常值得）；
  - `foreign_keys = ON`、`busy_timeout = 5000`、`temp_store = FILE`（大排序不占手机堆内存）、`mmap_size = 33554432`（32 MiB 温和映射上限）。
  - 生命周期切后台/长任务结束后执行一次 `PRAGMA wal_checkpoint(TRUNCATE)`，防止 `-wal` 文件膨胀占满手机存储。

#### 表结构（`PRAGMA user_version` 从 `0` → `1` 起步，显式事务迁移，禁 `migrate-on-read`）

拒绝桌面那种 `schema_version` 表 + `MAX(version)` 扫描写法（`qaqh-session/src/db/schema.rs:321`），直接用 SQLite 原生 `PRAGMA user_version`（整数，单值无歧义；若打开库发现 `user_version > CURRENT_USER_VERSION` 立即返回 `CoreError::UnsupportedSchema` 拒开，绝不降级硬读）。

```sql
CREATE TABLE sessions (
    session_id          TEXT PRIMARY KEY,
    title               TEXT NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL,
    archived_at_ms      INTEGER,
    provider_id         TEXT NOT NULL,           -- 非密 provider 档案 id
    model_selection_json TEXT NOT NULL,          -- qaqh_config_schema::provider::ModelSelection（零 api_key）
    current_epoch       INTEGER NOT NULL DEFAULT 1,
    next_ord            INTEGER NOT NULL DEFAULT 1,
    last_context_seq    INTEGER NOT NULL DEFAULT 0 -- context_entries 的已分配 seq 水位
);

CREATE TABLE turns (
    turn_id             TEXT PRIMARY KEY,
    session_id          TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    status              TEXT NOT NULL,           -- queued/running/awaiting_approval/cancelling/completed/cancelled/failed
    finish_reason       TEXT,
    failure_code        TEXT,
    failure_message     TEXT,                    -- 已脱敏
    usage_json          TEXT,
    started_at_ms       INTEGER NOT NULL,
    ended_at_ms         INTEGER
);
CREATE INDEX idx_turns_session ON turns(session_id, started_at_ms);

-- 模型历史唯一真源（直接吸收 ADR-0092 目标态，原生 `seq` 每会话单调）
CREATE TABLE context_entries (
    entry_id            TEXT PRIMARY KEY,
    session_id          TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    turn_id             TEXT REFERENCES turns(turn_id) ON DELETE SET NULL,
    seq                 INTEGER NOT NULL,
    entry_kind          TEXT NOT NULL,           -- 'message' | 'compaction'
    role                TEXT NOT NULL,           -- message 时为 user/assistant/tool/system；compaction 时为 system
    payload_json        TEXT NOT NULL,           -- Message 完整 JSON（含所有 ProviderState）或 CompactionRecord
    covers_through_seq  INTEGER,                -- entry_kind='compaction' 时记录覆盖到的 message seq
    created_at_ms       INTEGER NOT NULL,
    UNIQUE(session_id, seq)
);
CREATE INDEX idx_context_session_seq ON context_entries(session_id, seq);
CREATE INDEX idx_context_compaction ON context_entries(session_id, covers_through_seq);

-- context_entries 中图片/文档引用的显式关系表（GC 用 SQL JOIN，绝不 instr 扫 payload_json）
CREATE TABLE context_content_refs (
    session_id          TEXT NOT NULL,
    entry_id            TEXT NOT NULL REFERENCES context_entries(entry_id) ON DELETE CASCADE,
    ref_kind            TEXT NOT NULL,           -- 'blob' | 'document'
    ref_id              TEXT NOT NULL,           -- blob sha256 或 document_id
    PRIMARY KEY(session_id, entry_id, ref_kind, ref_id)
);
CREATE INDEX idx_ccr_target ON context_content_refs(ref_kind, ref_id);

-- UI 时间线派生投影（与对应 context_entries / 事件在同一 SQLite 事务写入，永不分叉）
CREATE TABLE timeline_blocks (
    block_id            TEXT PRIMARY KEY,
    session_id          TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    turn_id             TEXT REFERENCES turns(turn_id) ON DELETE SET NULL,
    ord                 INTEGER NOT NULL,
    kind                TEXT NOT NULL,
    payload_json        TEXT NOT NULL,           -- 本地 TimelineBlock 投影序列化（无 qaqh_protocol 类型）
    created_at_ms       INTEGER NOT NULL,
    UNIQUE(session_id, ord)
);
CREATE INDEX idx_blocks_session_ord ON timeline_blocks(session_id, ord);

CREATE TABLE approvals (
    approval_id         TEXT PRIMARY KEY,
    session_id          TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    turn_id             TEXT NOT NULL REFERENCES turns(turn_id) ON DELETE CASCADE,
    tool_call_id        TEXT NOT NULL,
    approval_kind       TEXT NOT NULL,           -- 'kernel_risk' | 'system_action'（如跳系统设置/权限引导）
    tool_name           TEXT NOT NULL,
    risk_tier           TEXT NOT NULL,           -- r0/r1/r2/r3
    action_summary      TEXT NOT NULL,
    justification       TEXT,                    -- 模型理由（仅展示，不可信）
    consequence         TEXT NOT NULL,
    offered_json        TEXT NOT NULL,           -- 本次真实供给的按钮与 Scope（GrantOffer 列表）
    state              TEXT NOT NULL,            -- pending/approved/denied/expired/cancelled
    resolved_scope      TEXT,                    -- once/session 或 null
    resolution_source   TEXT,                    -- user/system_picker/timeout/lifecycle/crash_recovery/cancel
    params_fingerprint  TEXT NOT NULL,           -- 审批时规范化参数 SHA-256（防批准后参数偷换 TOCTOU）
    created_at_ms       INTEGER NOT NULL,
    expires_at_ms       INTEGER NOT NULL,
    resolved_at_ms      INTEGER
);
CREATE INDEX idx_approvals_session_state ON approvals(session_id, state);

CREATE TABLE documents (
    doc_id              TEXT PRIMARY KEY,
    sha256              TEXT NOT NULL UNIQUE,    -- 内容寻址去重：同一文件重复导入复用 doc_id 或记多别名
    display_name        TEXT NOT NULL,
    mime_type           TEXT NOT NULL,
    doc_kind            TEXT NOT NULL,           -- pdf/docx/sheet/text/markdown/image/other_text
    size_bytes          INTEGER NOT NULL,
    blob_sha256         TEXT NOT NULL,           -- 原件 CAS 位置
    page_count          INTEGER,
    sheet_count         INTEGER,
    parse_state         TEXT NOT NULL,           -- imported（未解析）/indexing/ready/failed
    parse_error         TEXT,
    has_text_layer      INTEGER,                 -- PDF 是否有文本层（扫描件判定）
    pinned             INTEGER NOT NULL DEFAULT 0,
    created_at_ms       INTEGER NOT NULL
);
CREATE INDEX idx_documents_created ON documents(created_at_ms DESC);

CREATE TABLE doc_chunks (
    doc_id              TEXT NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
    chunk_index         INTEGER NOT NULL,
    locator_label       TEXT NOT NULL,           -- "第 3 页" / "Sheet:Q1!A1:F80" / "行 120-260"
    page_no             INTEGER,
    sheet_name          TEXT,
    char_count          INTEGER NOT NULL,
    text_blob_sha256    TEXT NOT NULL,           -- 大文本 chunk 也放 CAS，DB 只存索引/预览或小块内联；统一放 CAS 最稳
    preview_text        TEXT NOT NULL,          -- 前 500 字符预览供检索/卡片快速展示
    PRIMARY KEY(doc_id, chunk_index)
);

-- CAS Blob 登记表：物理文件在 files_dir/qaqh/blobs/<sha前2>/<sha后62>
CREATE TABLE blobs (
    sha256              TEXT PRIMARY KEY,
    size_bytes          INTEGER NOT NULL,
    mime_type           TEXT NOT NULL,
    created_at_ms       INTEGER NOT NULL
);

-- 所有指向 blobs 的存活引用都建显式关系（文档原件、chunk 文本、时间线缩略图、context 内图片）
CREATE TABLE content_refs (
    owner_kind          TEXT NOT NULL,           -- 'document' | 'doc_chunk' | 'timeline_block' | 'context_entry'
    owner_id            TEXT NOT NULL,
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256),
    PRIMARY KEY(owner_kind, owner_id, blob_sha256)
);
CREATE INDEX idx_content_refs_blob ON content_refs(blob_sha256);

-- BYOK 模型档案（非密配置；api_key 绝不落此表！只存 secret_alias 指向宿主安全存储）
CREATE TABLE provider_profiles (
    provider_id         TEXT PRIMARY KEY,
    label               TEXT NOT NULL,
    wire                TEXT NOT NULL,           -- chat/responses/messages/gemini
    base_url            TEXT NOT NULL,
    path_override       TEXT,
    auth_header_name    TEXT,                    -- 默认 Authorization Bearer；特殊如 api-key
    secret_alias        TEXT NOT NULL,           -- PlatformBridge 安全存储键别名
    custom_headers_json TEXT NOT NULL,           -- 非密自定义头（禁把 Authorization 写这里，写入时拦截）
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

-- 模型能力档案缓存（probe_models 探测结果 + 用户手动覆盖，按 model_id 存）
CREATE TABLE model_capabilities (
    provider_id         TEXT NOT NULL REFERENCES provider_profiles(provider_id) ON DELETE CASCADE,
    model_id            TEXT NOT NULL,
    context_window      INTEGER,
    max_output_tokens   INTEGER,
    supports_vision     INTEGER NOT NULL DEFAULT 0,
    supports_tools      INTEGER NOT NULL DEFAULT 1,
    supports_reasoning  INTEGER NOT NULL DEFAULT 0,
    reasoning_levels_json TEXT NOT NULL DEFAULT '[]',
    source              TEXT NOT NULL,           -- probed/user_override/assumed_default
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY(provider_id, model_id)
);

-- 授权与提权审计日志（追加写，定期按保留窗口裁剪，例如保留 30 天或 5 万行；零 API Key、零正文隐私原文）
CREATE TABLE audit_log (
    audit_id            INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id          TEXT,
    ts_ms               INTEGER NOT NULL,
    category            TEXT NOT NULL,           -- 'approval' | 'os_capability' | 'export' | 'url_open' | 'biometric'
    action              TEXT NOT NULL,
    target_summary      TEXT NOT NULL,           -- 例如虚拟路径或文档名，禁存整段文档文本/密钥
    decision            TEXT NOT NULL,           -- auto_r0/grant_hit/approved_once/approved_session/denied/expired/cancelled/os_granted/os_denied
    detail_json         TEXT NOT NULL            -- 结构化脱敏详情
);
```

#### CAS Blob 落盘与 GC 纪律

- **写 CAS（原始二进制流，不做 base64 往返）**：写 `blobs/.tmp-<ulid>` → 64 KiB 分块写入同时喂给 `Sha256` 与计数 → 写完核对预期大小与字节上限 → `flush()` + `sync_all()` → 计算得到 `sha256` 后目标路径 `blobs/<sha[..2]>/<sha[2..]>`：
  - 目标已存在：直接删除临时文件（去重命中），在 `blobs` 表 `INSERT OR IGNORE`；
  - 目标不存在：同文件系统 `fs::rename` 原子落位（`std::fs::rename` 在 Android/Linux 覆盖已存在目标也安全，但预检查存在即可免覆盖写放大）。
- **读 CAS 校验**：按需校验文件存在与大小；若读取时 sha256 与文件名不符（理论上仅外部 root 篡改才会发生），报 `CoreError::BlobCorrupted` fail-closed，不把脏字节喂给模型或 UI。
- **GC（引用计数 SQL 化，不用桌面 `instr` 扫全表）**：删除文档/会话/旧消息时，在同一事务里删 `content_refs` 对应行 → 查出 `NOT EXISTS (SELECT 1 FROM content_refs WHERE blob_sha256 = ...)` 的孤儿 `blobs` → **先删物理文件成功后再删 `blobs` 行（或反过来？正确顺序：先在事务里查出待删列表并删 `content_refs`/`blobs` 行提交，再异步 unlink 文件；若 unlink 前崩溃，启动时做一次“磁盘有文件但 `blobs` 表无行”的孤儿文件清扫即可，绝不留数据库指向不存在文件的悬空引用！）**。这个“先删 DB 引用、后清孤儿文件”的顺序保证任何崩溃时刻 DB 都不会指向半删文件，而孤儿物理文件下次启动可回收。
- **启动临时文件清扫**：每次启动扫描 `staging/`、`blobs/.tmp-*`、各 `scratch` 目录超过 24 小时的 `.tmp-*` 残留并删除（崩溃中断的导入/导出不会留下占满磁盘的半截 `.tmp` 永久堆积）。

#### 崩溃恢复（`store` 启动事务，先于任何 UI 订阅）

启动时在一个事务里：
1. 找出 `turns.status IN ('queued','running','awaiting_approval','cancelling')` 的所有回合 → 更新为 `status='cancelled'`、`finish_reason='process_interrupted'`、`ended_at_ms=now`。
2. 找出 `approvals.state='pending'` 的所有记录 → 更新为 `state='expired'`、`resolution_source='crash_recovery'`、`resolved_at_ms=now`。（**保证 UI 重启后绝不会展示一个背后没有 Actor 在等的“活”审批卡**。）
3. 对每个受影响会话扫描 `context_entries`（自最新 compaction 水位之后或全量按工具 call_id 哈希集扫描）：收集所有 assistant `ToolCall` 的 id 与所有 `ToolResult.tool_use_id` 做差集 → 为每个缺失结果的 `tool_use_id` 追加一条 `Role::Tool` 的 `ToolResult`（`ToolStatus::Cancelled`，文本说明“进程重启导致工具未完成执行，未自动重放”）到 `context_entries`，并投影对应 `timeline_blocks` 终态卡；把受影响会话 `current_epoch = current_epoch + 1`（使旧 UI 缓存游标失效走 `StaleCursor` 重拉）。
4. 将临时导入标记为 `parse_state='imported'` 但无正文索引的中间态文档保留在文档库（原件已完整拷入 CAS，未完成的索引在下次读取时惰性补齐即可）。

### 4.6 上下文组装与压缩（`context/`）

- **组装顺序**：系统提示词（含移动安全规则：只读工具优先、沙箱边界说明、可用挂载根说明、引导模型优先用系统 Picker 闭环工具、中文回复默认跟随用户语言）→ 最新一条有效 `compaction` 的摘要（作为 system 上下文块标注 `[Compacted prior context summary]`）→ 水位 `seq > covers_through_seq` 的 `context_entries` 模型消息（跳过 `entry_kind='compaction'` 行本身）→ 媒体水合（§2.3 发现 3 规则）→ 出站零 `ImageRef` 断言。
- **用量读数存 Actor，不用 `thread_local!`**：桌面 `context_usage.rs:30-33` 用 `thread_local!` 存 `LAST_API_CONTEXT`——在 `tokio::multi_thread` 2–4 worker 上，回合 future 每次 `.await` 后可能被调度到另一个 worker 线程，导致读到别的线程或旧的读数（其自身测试只能单线程闭环）。移动端把 `last_context_usage: Option<TokenUsageSnapshot>` **存在 `SessionActor` 结构体字段里**，每次收到 `Done`/`UsageUpdate` 在 Actor 内更新，随快照暴露给 UI 显示上下文水位。
- **水位估算公式**：
  - 有真实 API usage 时：`used_tokens` 取该次请求实际送入模型的 prompt 规模（按 `ProviderUsage` 与缓存语义取 `prompt_tokens` 与 `total_tokens - completion_tokens` 的保守较大值，确保缓存命中 token 仍计入窗口占用）。
  - 无 usage 兜底（首轮或供应商不报 usage）：按消息 UTF-8 字节估算（中文为主的文本保守按 `bytes / 2` 估算 token，图像按模型常见 tile 估算上限保守值，宁可提前压缩也不撞 400 context overflow）。
  - `window_tokens` 来自 `model_capabilities.context_window`；未知时默认按保守 `32_768` 计并允许用户在设置里改。
- **压缩触发与水位线规则**（吸收 `context_compact.rs:16-74` 正确部分，去掉其 `watch::channel` 新建独立取消的孤儿问题）：
  - **时机**：只在**安全回合边界**触发（当前批次所有工具均已结算、无悬挂 ToolCall，且准备发起下一轮模型请求之前，或一回合刚 `Completed` 之后）。绝不在工具执行一半、assistant `ToolCall` 刚落库还没 `ToolResult` 时压缩前缀。
  - **阈值**：`used_pct >= auto_compact_threshold_pct`（默认 `80%`）。先做一次“轻量折叠检查”：如果只是因为历史页图/超大工具结果占位，优先依赖 `stale_image_boundary` 与工具输出外置（我们的工具输出超预算时已外置成 Blob 回执，本就不容易撑爆）；仍超阈值才做模型摘要压缩。
  - **摘要范围**：保留最新一轮真实用户输入及其后续内容不动（`compaction_prefix` 选取 `seq < 最新真实 User 消息 seq` 的前缀，确保**永不压缩掉用户最新指令**），调用 `chat_stream`（`tools = None`、独立短超时、共享当前回合 `CancellationToken`——取消回合时摘要也一起取消，不另起无人管的孤儿 `watch` channel）。
  - **原子推进**：摘要非空且非取消才在事务中插入 `entry_kind='compaction'` 行（记录 `covers_through_seq`），并投影一条 `CompactionSummary` 提示块（UI 可见“已压缩早期上下文”并支持点击查看摘要，不偷偷黑箱截断）；摘要失败/为空/取消**不移动水位线**，本轮直接带着完整历史尝试或返回上下文超限明确错误。

---

## 5. 模型网关 `gateway/` 详细设计

### 5.1 BYOK 凭证流（零落盘明文、零日志泄密）

1. **存储**：用户在设置页输入 API Key → core 立即调 `PlatformBridge::put_secret(alias, key)` 存入宿主安全区（Android Keystore 加密 / OHOS Asset Store），`provider_profiles` 表只存 `secret_alias`（如 `"byok/prov_01J..."`）与非密 `base_url`/`wire`/`model`。
   - 用户覆盖更新 Key 时先写新密文成功再更新 `provider_profiles` 指针；删除 provider 档案时调 `delete_secret(alias)`。
   - `custom_headers_json` 入库前检查：**禁止**用户把 `Authorization` / `x-api-key` 明文写进自定义头绕过安全存储（若确需自定义鉴权头，只允许通过 `auth_header_name` 指定头名、Key 本体仍走 `secret_alias` → `with_auth_header(header_name, value_prefix)`，这样 `ProviderConfig` 内部照样对 Key 打 `<redacted>`，且不会在 DB 自定义头 JSON 里落明文 Key！）。这一点非常关键——否则用户配一个 Azure/OpenRouter 自定义头就把明文 Key 存进 SQLite 了。
2. **取用与生命周期**：`gateway` 发起请求前才 `bridge.get_secret(&profile.secret_alias).await` 取 Key 注入 `ProviderConfig.api_key`（`ProviderConfig` 的 `Debug` 已做 `<redacted>`，见 `gateway.rs:244-250`）。请求结束后 `ProviderConfig` 随调用帧释放；不在 core 里建全局 `HashMap<alias, String>` 长期缓存明文 Key（移动端后台切走/锁屏时内存驻留明文 Key 越少越好）。`probe_models` 同理用完即弃。日志宏调用处禁止打印 `ProviderConfig` 全字段、请求头或响应原始 body（`qaqh-llm` 内部有 `safe_provider_error_body` 截断 200 字符并替换 Key，移动端审计只记 `ErrorKind` 与脱敏 `code()`，不把未脱敏 `anyhow` 长字符串原样写 `audit_log`——`audit_log` 写错误前统一过一遍本地密钥串替换过滤器：把本次调用内存中的 Key 字符串替换为 `[REDACTED]` 再落库/记日志）。

### 5.2 单次流式调用（`gateway/stream.rs`）

公开 `chat_stream` 的事件形态（经 `qaqh-engine/src/provider_stream.rs:49-128` 实码验证）：
- `StreamEvent::ContentDelta(String)`
- `StreamEvent::ReasoningDelta { kind, text }`（过滤 `!kind.is_displayable()` 的加密/摘要不可展示类后给 UI 显示 reasoning 进度）
- `StreamEvent::ToolCallProgress { index, id, name, args_chunk }`（仅用于 UI 实时参数预览）
- `StreamEvent::NativeToolProgress { .. }` / `NativeToolCompleted`（首期我们不声明 server 端原生工具，若模型端返回也做有界记录）
- `StreamEvent::UsageUpdate(usage)`
- `StreamEvent::Done { raw_message, usage, stop_reason }` —— **`raw_message` 是完整 `Message`**（含 `ProviderState`、reasoning 签名、完整 `ToolCall`），**必须把它作为权威 assistant 消息落 `context_entries`**，自己绝不拿 `ContentDelta` 拼接字符串去重建 assistant `Message`（否则会丢 Anthropic thinking signature / Responses item 等关键 `ProviderState`，下一轮请求被供应商拒收或推理断裂——桌面 ADR-0092 第 16 行就踩过“只抽 OpenAIResponses 格式导致其他供应商 ProviderState 跨回合丢失”的坑）。
- `StreamEvent::Error { kind, message }`：`kind` 是 `qaqh_llm::ErrorKind`，调公开 `kind.is_retryable()` 判可重试性。

调用骨架（逻辑伪码，正式代码返回 `Result` 不 `unwrap`）：

```rust
pub async fn stream_once(
    provider: &qaqh_llm::ProviderConfig, // api_key 已注入；retry 已写 RetrySpec（控制 idle_timeout_secs 等）
    messages: Vec<Message>,
    tools: Vec<qaqh_tool_core::ToolDef>,
    max_tokens: u32,
    effort: Option<String>,
    limits: &GatewayBudget,              // wall_timeout(默认10min), stall_timeout(默认90s，与RetrySpec一致)
    cancel: &qaqh_llm::CancellationToken,
    on_event: &mut (dyn FnMut(GatewayProgress) + Send),
) -> Result<GatewayCompletion, GatewayFault> {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // 桥：cancel token 取消时同时置位 AtomicBool 让 chat_stream 内部检查点也能看到
    let bridge_flag = flag.clone();
    let bridge_cancel = cancel.clone();
    let flag_watcher = tokio::spawn(async move {
        bridge_cancel.cancelled().await;
        bridge_flag.store(true, std::sync::atomic::Ordering::Release);
    });

    let mut stream_fut = Box::pin(qaqh_llm::chat_stream(
        provider, messages, if tools.is_empty() { None } else { Some(tools) }, None,
        max_tokens, effort, None, // user_id 默认 None，最小身份披露
        Some(&flag), &mut |ev| { /* 同步回调：转 GatewayProgress 推入有界 channel 给外层消费 */ },
    ));

    // 注意：chat_stream 的 on_event 是同步 FnMut，不能在里面 .await；用 tokio::sync::mpsc::unbounded_channel
    // 或 bounded try_send 把事件送给外层循环处理（外层循环在 tokio runtime 内 select! 收取并做墙钟/取消 select）。
    // 外层 select! 结构：
    // tokio::select! {
    //     biased;
    //     _ = cancel.cancelled() => { flag.store(true, ...); drop(stream_fut); return Cancelled } // 立即 drop！
    //     _ = &mut wall_sleep => { flag.store(true, ...); drop(stream_fut); return Timeout }
    //     ev = progress_rx.recv() => { 更新 last_event_at；按事件类型转发给 Session Actor；Done/Error 时收尾 }
    //     res = &mut stream_fut => { ... 处理返回 Result，校验是否收到 Done，做 finish 归一 }
    // }
    // 任何提前返回路径（取消/超时/字节超预算）都 drop(stream_fut) 并 flag_watcher.abort()，绝不 .await 挂起流收尾。
}
```

- **`Done` 与 `finish` 归一**：参考桌面 `provider_job.rs` 的 `ProviderFinish`（`Stop`/`ToolUse`/`Length`/`Incomplete`/`Unknown`）在本地 `gateway/` 定义同名概念精简版（命名 `FinishReason`，避开撞名）：
  - `stop_reason == "max_tokens"` / `"length"` 或 `raw_message` 含 `is_hanging_tool_use()`（`ContentPart` 自带方法，`model/mod.rs:276`）→ **绝不执行该批工具**！把该 assistant 消息标为不完整（或不写入有效工具执行队列），落一条明确的 `Notice` / `ToolResult` 错误说明“模型输出达到 max_tokens 被截断，参数不完整已拒绝执行”，提示调大 `max_output_tokens` 或让模型分块输出。这是防止半截 JSON 参数造成错误文件写入的关键防线。
  - 收到重复 `Done`（`provider_stream.rs:77` 专门防 `duplicate_done`）：以第一笔 `Done` 为准，后续重复记告警不二次落库。
  - 流结束没收到 `Done` 也没收到 `Error`（`EmptyStream`）：判 `ProviderFailureKind::EmptyStream` 失败，不伪造空成功 `Completed`。

### 5.3 面向手机流量套餐的重试策略（区别于桌面自动重试）

桌面网络通常在宽带下，重试代价小；手机用户常在蜂窝流量下，带着几十页文档上下文静默重发很烧钱。本地策略：

1. **可自动重试条件（须同时满足）**：`ErrorKind::is_retryable()` 为真、非用户取消、非 context overflow（context overflow 应走压缩或明确报错，不能原样重试）、且**尚未向 UI 发出任何 `ContentDelta` 正文 token**（纯连接失败/首字节前 429/5xx 才安全自动重试，重试不会在 UI 上产生重复半截话）。
2. **重试参数**：遵循 `qaqh-llm` 内部 `RetrySpec`（`ProviderConfig.retry` 配 `max_retries = 2`、`base_delay_secs = 1`、`max_delay_secs = 15`），外层若捕获 `StreamEvent::Error` 终止也按同一上限封顶；尊重 `parse_retry_after`（`lib.rs:72` 公开导出）解析服务端 `Retry-After` 头，但设单次等待上限（如最多等 20 秒，超过则告诉用户“供应商限流，请稍后再试”由用户点击重试，不傻等几分钟）。
3. **已输出部分正文后断流**：不静默自动重发！保留已流出的部分文本块并明确标记“连接中断（内容不完整）”，追加一张可点击的**“从断点继续 / 重试本轮”操作卡**由用户决定（避免花两份 token 钱还不告知用户）。

---

## 6. 移动文件系统 `fs/` 深度设计（为什么必须本地特化）

### 6.1 桌面 fs 模型在手机上失效的 5 个根因

1. **外部文件没有 POSIX 路径**：Android SAF 选中的是 `content://com.android.providers.../document/...` URI，HarmonyOS `DocumentViewPicker` 给的是沙箱 URI。它们只能经 `ContentResolver` / 鸿蒙 `fs.open` 打开，**`std::fs::File::open(Path::new("content://..."))` 必然失败**。桌面 `qaqh-tool-fs` 把 `workspace_root: PathBuf` 与 `fs::canonicalize` 当根基，遇到 URI 直接失效。
2. **外部 URI 授权有时效，且持久授权有硬槽位上限**：
   - Android `takePersistableUriPermission` 每个应用在系统中的持久 URI 授权槽位有限（AOSP 历史上每用户每应用上限约 **128–512** 量级，常见实测上限 **512** 或更低）；无节制对每个导入文件调持久化，积累到上限后所有持久申请抛 `SecurityException`，越导越坏。
   - 鸿蒙 `authMode` 持久授权按 ADR §E.19 实证**仅 2-in-1 设备有效**，手机端不能把后续读取寄希望于持久 URI 权限。
   - **结论**：唯一可靠模型是 **“Picker 回执 → 立即流式拷入 App 沙箱 → 后续模型与解析器只读写沙箱副本”**（与 ADR §E.19 完全一致）。默认**不调** `takePersistableUriPermission`，彻底绕开槽位耗尽。
3. **桌面 `ToolCallContext` 与沙箱进程模型不存在**：
   - `SandboxSpec.writable_roots` + `PermissionLevel` 是给“脱离 App 单独 spawn 的子进程（沙箱 worker / shell）”划目录用的。手机首期没有子进程，Agent 工具与 App 同 UID 同进程运行，Linux 文件权限位不会拦它读 `/data/data/自己包名` 下任何文件——**沙箱隔离必须由内核自己的 `fs/` 代码边界强制保证**（靠 VFS 映射与白名单，而不是靠 OS 文件权限位），同时也不能误以为“OS 应用沙箱”会替你挡住模型读自己的密钥文件！
   - 这就是为什么**绝不能给模型工具暴露一个能传任意宿主绝对路径的 `PathBuf` 参数**：虽然 Android 沙箱挡住了别的 App 的私有目录，但挡不住模型读到你自己 App 的 SQLite DB、Keystore 密文文件或其他会话的草稿。内核 VFS 就是模型与宿主文件系统之间的硬隔离墙。
4. **内存与存储体积约束**：手机内存普遍 6–12GB（单个 App 可用堆/Native 内存受 LMK 限制，常见软上限几百 MB 到 1–2GB），把 100 MB 文件一次 `read_to_string` / `read_to_end` 或经 JNI 转 base64 String 会直接 OOM 闪退。所有 fs 路径必须**流式 + 分块 + 有界预算**。
5. **外部存储/缓存目录随时可能被系统回收**：`cacheDir` 在系统存储不足时会被系统自动清理。模型上下文引用的图片或外置工具输出若放在 `cacheDir`，会出现“上一秒模型看过的图，下一秒 `read_image` 返回文件不存在”的诡异幻觉诱因。

### 6.2 三层命名空间严格隔离（核心架构图）

```text
模型可见的世界（只懂字符串 VirtualPath 和 doc_id）：
    /docs  /workspace  /scratch        doc_id = "doc_01J..."
        │  resolve_vpath + MountTable + 权限矩阵
        ▼  （内部私有类型，从不序列化给模型）
内核宿主物理层（Rust 内部 PathBuf，仅在 files_dir / cache_dir 下）：
    MobilePaths.files_dir = 宿主注入的 Context.getFilesDir() / context.filesDir
      ├─ qaqh/db/qaqh_mobile.db          [永不挂载进模型 VFS]
      ├─ qaqh/blobs/<s2>/<rest62>        [永不直接挂载进模型 VFS；模型只能经工具间接读内容]
      ├─ qaqh/workspace/                 [挂载为 /workspace：跨会话持久草稿，R0 读 / R1 写]
      ├─ qaqh/staging/                   [内部原子写/导入暂存 .tmp，模型不可见]
      └─ qaqh/sessions/<sid>/scratch/    [挂载为 /scratch：当前会话专属暂存，R0 读 / R1 写]
    MobilePaths.cache_dir = 宿主注入的 Context.getCacheDir() / context.cacheDir
      └─ qaqh/thumbs/                    [仅 UI 缩略图缓存，可重建；模型读图一律走 CAS 不走这里]

外部平台世界（模型完全看不到裸字符串，只有不透明 token）：
    Android: content://... SAF URI / Photo Picker Uri
    OHOS:    DocumentViewPicker 沙箱 URI / photoAccessHelper URI
        ▲  只在 PlatformBridge 内部持有（token -> Uri 映射存在桥侧注册表）
        │  导入（流式 copy -> CAS） / 导出（Save Picker 返回目标 handle -> 流式写出）
```

#### `MobilePaths` 注入与启动自检

- 构造 `MobileCore::init(MobilePaths { files_dir, cache_dir }, bridge, config)` 时**显式传目录**，绝不调用 `qaqh_config_schema::platform::data_dir()`（它会去读 `HOME` 环境变量，§2.2 已述不可靠）。
- 启动 fail-closed 自检：
  - 两个路径非空、为绝对路径、且 `files_dir != cache_dir`、互不包含（若 cache 在 files 内或反之直接报错，防配额计算重叠）；
  - `create_dir_all` 预创建 `qaqh/db`、`qaqh/blobs`、`qaqh/workspace`、`qaqh/staging`、`qaqh/sessions`；
  - 检查不可符号链接（`symlink_metadata` 确认各目录本身不是 symlink）；
  - 经 `PlatformBridge::storage_quota()` 读取可用字节数（Android 用 `android.os.StatFs`、鸿蒙用 `fs` 模块 statfs 接口、Windows 宿主 mock），确认可用空间高于最低运行阈值（如 64 MiB）才开 SQLite。

#### 模型可见的 3 个虚拟挂载根

| 挂载根 | 物理位置 | 内容语义 | R0 读 | R1 写 | R1 删除 |
| --- | --- | --- | --- | --- | --- |
| `/docs` | **虚拟合成视图**（由 `documents` 表 + CAS 中的派生文本动态生成，非真实目录） | `/docs` 列文档；`/docs/<doc_id>/meta.json`、`/docs/<doc_id>/text.md`（或 `pages/<n>.txt`）只读派生文本 | ✅ 直接允许 | ❌ 拒绝 | ❌ 永不给模型删除用户文档库的权限（删文档只能用户在 UI 手动操作） |
| `/workspace` | `files_dir/qaqh/workspace/` | 跨会话共享持久草稿、生成的报告/Markdown/文本成果（用户能在文档库“工作区文件”里看到并导出） | ✅ 直接允许 | ⚠️ R1 审批/Session Grant | ⚠️ R1 强制 `Once` |
| `/scratch` | `files_dir/qaqh/sessions/<当前会话 id>/scratch/` | 当前会话的临时中间产物、工具超限外置的临时文本 | ✅ 仅当前会话可读 | ⚠️ R1 审批/Session Grant | ⚠️ R1 强制 `Once` |

- 只暴露这 3 个根：**不暴露 `/inbox` 原始二进制目录**（原始导入二进制永不通过 `fs_read` 给模型——模型读文档走 `read_doc_chunk`/`search_doc_text`，导出原件走 `export_document(doc_id)`）。这样模型永远不会误调 `fs_read` 把一个 80 MB PDF 二进制读进上下文。
- `/docs/<doc_id>/text.md` 等虚拟文件的 `fs_read` 内部直接转为读 `doc_chunks` 或生成纯文本流，**带 `fs_read` 同样的字节/行数窗口截断**，不让它变成绕过 chunk 预算的超大读取后门。

### 6.3 `VirtualPath` 解析算法（纯函数，零 IO，先行拒绝一切畸形输入）

工具参数里的路径字段统一反序列化为 `String` 后交给唯一入口 `fs::vpath::resolve(session_id, raw: &str) -> Result<ResolvedVfs, FsFault>`：

1. **字符与长度硬拒绝**（命中直接返回 `FsFault::InvalidPath`，不给模糊兜底）：
   - 空字符串、纯空白；长度 > 1024 字节；
   - 含 NUL（`\0`）或任何控制字符（`< 0x20` 或 `0x7f`）；
   - 含反斜杠 `\`（在 Windows 宿主测试与跨端一致性上消灭 `..\foo` 转义歧义；模型统一只用正斜杠 `/`）；
   - Windows 盘符/保留前缀（如 `C:`、`C:/...`、`\\?\`）或任何 `://` scheme 模式（用解析器检查首段是否匹配 URI scheme `^[A-Za-z][A-Za-z0-9+.-]*:`）：直接拦截 `content://`、`file://`、`http://`、`data:` 等——**模型往路径参数里塞 URI 一律判 `path_must_be_virtual`**，并在错误 `hint` 里告知模型“请使用 /workspace、/scratch 虚拟路径或 doc_id”。
2. **挂载根白名单与组件归一**：
   - 要求以 `/` 开头（相对路径拒绝——不给模型一个会随 cwd 漂移的相对路径语义；cwd 概念在移动端没有意义）；
   - 按 `/` 切分组件：忽略空组件和 `"."`；遇 `".."` 执行弹栈，但**当栈内元素数 <= 1（只剩挂载根）时仍遇 `".."`，直接返回 `path_outside_mount` 错误**，而不是静默钳制到根（静默钳制会让模型以为写到了 `/workspace/..` 的目标，实际写到了根目录下的某文件，属于静默重定向写入目标）；
   - 栈首必须是 `"docs"`、`"workspace"`、`"scratch"` 三者之一，否则返回 `FsFault::MountNotAllowed { root }`。
3. **隐藏与保留名保护**：
   - `/workspace` 或 `/scratch` 下任何组件以 `.` 开头且不在显式允许列表（例如用户显式要 `.gitignore`？首期最稳：**拒绝所有 `.` 开头隐藏文件组件**，防模型乱建隐藏配置或 `.qaqh-*` 临时文件；我们的内部 `.tmp` 文件也都放 `staging/` 或带不可猜测后缀但在 rename 时原子替换）→ 简化：**虚拟路径禁止任何以 `.` 开头的文件/目录名**，文档说明该约束，从源头防止 `.tmp` 半成品被模型读到或模型写到隐藏角落。
   - Windows 宿主测试兼容：校验组件不含 `:`、`*`、`?`、`"`、`<`、`>`、`|` 等跨平台非法字符（保证同一份沙箱测试在 Windows 与 Android/OHOS 行为完全一致，且 Android 上文件名含这些字符在导出到某些 PC/SD 卡文件系统时也会出问题）。
4. **映射到宿主路径与物理包含校验（防 symlink）**：
   - `base_dir = match mount { Workspace => paths.workspace_root(), Scratch => paths.session_scratch_dir(session_id), Docs => 虚拟只读不落盘 }`；
   - `physical_path = base_dir.join(components[1..])`；
   - 对 `/workspace`、`/scratch` 落盘访问前，用 `fs::symlink_metadata` 逐级检查从 `base_dir` 到父目录的**每一个已存在组件**：若 `file_type().is_symlink()` 一律返回 `FsFault::SymlinkNotAllowed`（App 沙箱正常无 symlink，发现即异常）；不存在中间目录在写入时用 `create_dir` 逐级创建并复查类型；
   - 打开已存在文件读取时用 `OpenOptions::new().read(true)`（在 unix/Android/OHOS 可用 `std::os::unix::fs::OpenOptionsExt::custom_flags(libc::O_NOFOLLOW)`？——**core 要 `#![forbid(unsafe_code)]` 且不引 `libc`**，所以不用 `O_NOFOLLOW`：在已确认父链全为真实目录、`symlink_metadata` 确认目标本身非 symlink 后直接打开；沙箱目录由本 App 独占写且工具层串行 R1 写、无外部不可信进程往里种 symlink，TOCTOU symlink 风险在 App 私有 `filesDir` 内不成立，而 `/workspace` 也只在本 App 内部写。文档如实写明这个前提，不虚标 `O_NOFOLLOW`）。
5. **路径参数在审批前后两次解析（防 TOCTOU）**：
   - 审批前 `plan()` 阶段解析一次得到虚拟规范化字符串（如 `/workspace/notes/todo.md`）展示在审批卡上；
   - 用户批准生成 `ExecutionTicket` 时把**规范化后的虚拟路径与原始 `params` 指纹一起绑进 ticket**；
   - 真正执行时从 ticket 的已验证参数构造执行（或重新校验 `sha256(规范化参数) == ticket.params_fingerprint`），保证**用户批准的是哪个路径/哪段内容，执行的就是哪个**，模型/客户端无法在批准后用原 `call_id` 塞另一份参数重放（重放防护见 §7.2 第 7 条）。

### 6.4 沙箱文件读写、编辑与配额细则

#### 读（R0：`fs_read` / `fs_list` / `fs_stat` / `fs_search`）

- `fs_read(path, offset_line: Option<u32>, max_lines: Option<u32>)`：
  - 先 `metadata` 查大小：单文件若 > 32 MiB 即使窗口读取也按流式 `BufReader` 跳到 `offset_line`（边跳行边丢弃，不一次性读全文件进内存），避免大文本爆内存。
  - 二进制防线：读首 8 KiB 检查是否含 `0x00`（或已知二进制魔数 PDF/ZIP/PNG）→ 若是二进制直接返回结构化错误 `FsFault::BinaryNotReadableAsText`（提示“请用 `read_doc_chunk` 读取导入文档，或用 `read_image` 看图”），绝不 `String::from_utf8_lossy` 灌一堆乱码进模型。
  - 文本窗口预算（吸收桌面 `file_shared` 的 `READ_MAX_*` 思想，数值按移动端收紧）：默认 `max_lines = 400`（硬上限 1000）、单行最长 `1500` 字符（超出截断并标 `… [line truncated]`）、单次总返回字节硬上限 `32 KiB`（UTF-8 边界截断，置 `ToolOutputPayload.truncated = true` 并在末尾写明 `next_offset_line` 方便模型续读）。
- `fs_list(path, max_entries: Option<u32>)`：只列一层目录项（默认上限 200 项，按类型分组/字典序稳定排序，返回名称/类型/大小/修改时间，**不返回宿主真实绝对路径**，只回虚拟路径）；`/docs` 直接查 `documents` 表返回 `[{doc_id, display_name, doc_kind, size_bytes, page_count}]`。
- `fs_stat`：返回虚拟路径、是否存在、类型、字节大小、行数（仅小文本 ≤8 MiB 才给行数，大文件省略防全扫）、`sha256`（仅 ≤8 MiB 文本给 hash 供乐观锁；大文件提示直接调工具）。
- `fs_search`（沙箱内文本搜索，R0）：只搜 `/workspace` 或 `/scratch` 下的文本文件（跳过二进制与 >2 MiB 单文件），用 `regex`（大小写敏感/不敏感参数）逐行匹配，限制总扫描字节（如 ≤16 MiB/次）、最大命中数（如 100 条）、每条 excerpt 长度（如 200 字符）；超时 5 秒且响应取消令牌。文档全文搜索另走 `search_doc_text`（读 `doc_chunks`）。

#### 写与编辑（R1：`fs_write` / `fs_edit` / `fs_mkdir` / `fs_delete`）

- **允许的根**：只有 `/workspace` 和 `/scratch`；`/docs` 一律拒绝写。
- **单文件写入上限**：`fs_write` 默认上限 `2 MiB`（模型一次工具调用输出的文本本来就不该超 2 MiB；更大产物应通过程序/文档导出分块追加？为保持简单，模型写文本草稿上限 `2 MiB` 足够写长篇报告；`2 MiB` 参数本身也要防模型传超大参数，工具运行时参数解析前检查 `args_json` 长度 ≤ 4 MiB 直接拒收超大工具参数）。
- **乐观并发（防覆盖期间变更）**：覆盖已存在文件或做 `fs_edit` 时要求/校验 `expected_sha256`（当目标文件已存在且未传 `expected_sha256` 时，若目标 > 0 字节则返回 `precondition_required` 提示模型先 `fs_read` 拿 hash 再写——新文件 `create_new` 模式不需要 hash，但若文件已存在且模型指定 `mode = "create"` 则返回 `already_exists`，绝不意外覆盖）。
- **原子写**：在 `staging/` 同卷目录建 `.tmp-<ulid>` → 写入 `BufWriter` → `flush` + `sync_all` → 落盘前再次确认目标未被他人改掉（比对 `expected_sha256`）→ `rename` 原子替换到目标路径。取消发生时删除 `.tmp`（若删除失败留待启动清扫），原文件分毫未动。
- **`fs_edit` 用精确字符串替换，不让模型写行号 patch**：
  - 参数：`{ path, edits: Vec<{ old_text: String, new_text: String, expected_count: Option<u32> }>, expected_sha256: String }`（一次调用内多个 `edits` 按顺序应用到同一内存文本缓冲区）。
  - 规则：先验 `expected_sha256` 与当前文件一致 → 应用每个 `edit` 时统计 `old_text` 出现次数，必须为 1（或等于 `expected_count`），出现 0 次或 >1 次立即整体失败返回清晰诊断（如“第 2 处 old_text 匹配到 3 处，请补充更多上下文或调整范围”），**绝不只替换第一处造成误改**；全部 edits 在内存应用成功后一次性原子写盘。
  - 相比 `apply_patch` unified diff，精确替换没有 hunk 行号漂移、上下文行空格猜测问题，在移动端模型调用成功率显著更高，且预算可控（内存中的目标文件上限 `2 MiB`）。
- **审批卡 diff 预览（内核用 `similar` 生成，非模型生成）**：在 `plan()` 阶段（文件 ≤ 512 KiB 文本时）读取旧内容 + 试算新内容，用 `similar::TextDiff::from_lines` 生成 unified diff 摘要（最多展示 120 行 / 8 KiB，超出标 `[diff truncated]`），附在审批卡的 `diff_preview` 字段里——用户在点批准前能**亲眼看到模型到底改了哪几行**，这比只看一句“允许写入文件吗”安全得多，也是桌面 `FileMutation` 工具卡体验在移动端的正确传承。
- **配额与可用磁盘空间护栏**：
  - 每次写入前调 `PlatformBridge::storage_quota()` 查可用字节：要求 `available_bytes > write_bytes + 32 MiB` 安全余量（CAS 导入按 §6.5 更严余量）；不足返回 `FsFault::InsufficientStorage`（`retryable: false`，提示用户清理手机空间），**绝不把系统盘写到 0 字节导致 SQLite WAL 失败**。
  - 沙箱目录软配额：`/scratch` 每会话上限默认 `128 MiB`（超出让模型清理或删旧临时文件，工具拒绝继续写 `/scratch`），`/workspace` 软配额默认 `512 MiB`（可在设置里查看占用并由用户清理；模型在 `/workspace` 写满配额返回明确配额错误而非无限吃满手机）。

### 6.5 外部文件导入与导出（`PlatformBridge` 流式契约）

#### 模型参数边界：永不出现裸 URI

- 模型工具参数里**没有** `uri: String` 这种字段！
- 用户导入：UI 调 `MobileCore::import_documents(PickerFilter)`（内部核心命令，不经过模型）→ core 调 `bridge.pick_documents(PickerRequest)` 弹系统 Picker → 桥侧拿到平台 URI 后**在桥侧注册表生成不可猜测的随机 `source_token`**（形如 ULID 随机串，只作为键查内部映射表，外部猜不到也伪造不了）→ 返回给 core `Vec<PickedSource { source_token, display_name, declared_size, mime_hint }>`（`declared_size: Option<u64>`）。
- 核心收到 Picker 回执后**立刻开始流式导入沙箱**（插入高优先级任务，不排在当前正在跑的长对话回合后面等半小时——外部 URI 临时读授权随时可能失效！若当前正在通话/模型流，导入 IO 与其并行不悖，因为导入只用 bridge storage 与 `files_dir` 磁盘，不占模型网关和会话 Actor）。
- 导入任务的模型侧触发方式：用户导入完成后，文件进 `documents` 表，模型通过 `list_documents` 看到 `doc_id` 自然可引用；用户发消息时也可以把刚导入的 `doc_id` 作为附件引用附在 prompt 里（core 在 user `Message` 里注入一段文档附件清单文本：`[用户附上文档：doc_id=doc_01J...，文件名=xxx.pdf，共 N 页/字数约 M，可用 read_doc_chunk/search_doc_text 读取]`——模型拿到的依然是 `doc_id`，不是宿主路径或 URI）。

#### 流式导入管道（`docs/ingest.rs` + `PlatformBridge::storage`）

流式读取采用**同步分块 `ReadStream` trait + core 在 `spawn_blocking` 中循环拉取**的契约（与 §9.2 完全一致，不额外引 `tokio` `io-util`/`futures-io` 适配，宿主实现与 mock 都最简单）：

```rust
pub trait ReadStream: Send {
    /// 读取最多 buf.len() 字节；返回实际读取字节数（0 表示 EOF）。
    /// 允许做阻塞 IO；core 只在 spawn_blocking 线程内调用，不卡 tokio worker 与 UI 线程。
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BridgeError>;
}

pub struct ExternalSourceMeta {
    pub declared_size: Option<u64>,
    pub display_name: String,
    pub mime_hint: Option<String>,
}

pub struct ExternalReader {
    pub meta: ExternalSourceMeta,
    pub stream: Box<dyn ReadStream>, // Drop 必须关闭底层 fd / 流，宿主桥实现 RAII 保证
}
```

- 导入执行步骤（第 1–4 步的流式拷贝与磁盘写全部放在一次 `spawn_blocking` 闭包内执行，内部每块用 `CancellationToken::is_cancelled()` 同步原子布尔检查取消）：
  1. 调 `bridge.open_external_read(source_token).await`（打开句柄本身很快；随后把返回的 `ExternalReader` move 进 `spawn_blocking` 拷贝闭包）拿到 `ReadStream` 与 `meta.declared_size`。
  2. 预检：`declared_size` 若已知且 > `config.max_import_file_bytes`（默认 **100 MiB**）→ 立即关闭流并返回 `file_too_large`（告知用户当前单文件上限）；同时查可用磁盘空间须满足 `available > min(declared_size.unwrap_or(100MiB), max) + 64 MiB` 余量（若 `declared_size` 未知按上限余量保守预检或至少保留 `max + 64 MiB` 可用）。
  3. 在 `staging/import-<ulid>.tmp` 写入，每次循环读入栈上/复用的 `64 KiB` buffer（`vec![0u8; 65536]` 复用，不每次分配）→ 检查 `cancel.is_cancelled()` → `sha256.update(&buf[..n])` → 写文件 → 累计 `total_bytes`，**一旦 `total_bytes > max_import_file_bytes` 立即中止删除 `.tmp` 报错**（防 `declared_size` 谎报小实际超大）。
  4. 完成后 `sync_all`、移动 `.tmp` 到正式暂存位（或直接进入 CAS 目录），通过 `docs/sniff.rs` 做**魔数嗅探**（不信任扩展名和 Picker 报的 mime）：
     - `%PDF-` → PDF（交给 `lopdf` 探测页数与是否加密；加密 PDF 若需密码，首期明确报 `encrypted_pdf_unsupported` 返回给 UI，不假装解析成功）；
     - `PK\x03\x04`（ZIP）→ 用 `zip` 只列中央目录条目名（**先不全解压**）：存在 `[Content_Types].xml` 且包含 `word/` 主文档 → DOCX；含 `xl/` → XLSX/表格（用 `calamine` 支持范围校验， `.xls` OLE 老格式若 `calamine` 支持可识别魔数 `D0 CF 11 E0`，首期表格优先 `.xlsx`/`.csv`，`.xls` 视 `calamine` 实测确定并写明）；若扩展名或包名提示 `.docm`（或内部有 `vbaProject.bin`）→ **直接拒绝导入并明确提示“首期不支持含宏文档（.docm）”**（比“导入但不执行”更干净，沙箱里干脆不存宏二进制）；
     - UTF-8 / UTF-16 BOM / 有效 UTF-8 文本流 → `text` / `markdown`（CSV 按 `text/csv` 或表格导入处理——CSV 用有界行读取转 Markdown 分块，简单可靠）；
     - 图片魔数（PNG `\x89PNG\r\n\x1a\n`、JPEG `\xFF\xD8\xFF`、WebP `RIFF....WEBP`）→ `image`，读图片尺寸并校验像素上限（如 > 100 MP 拒绝防解码炸弹）；
     - 都不匹配 → 返回 `unsupported_file_type` 拒绝导入（**不盲目 fallback 当纯文本读二进制**，错误提示支持格式清单）。
  5. 原件字节写入 CAS（直接复用已算好的 sha256，硬链接或 rename 进 `blobs/<s2>/<rest>`，若 CAS 已有同 hash 文件直接删临时文件复用——同一文件导入两次不占双倍磁盘！）。
  6. 同一事务登记 `documents` 行 + `content_refs`（`owner_kind='document'`, `blob_sha256`），发 `DocumentImported` Reliable 事件给 UI 与文档库。
  7. **懒解析分块**：导入阶段不做全量 PDF/DOCX 正文分块（导入动作保持 1 秒内完成的轻快感）。当模型第一次调 `read_doc_chunk`/`search_doc_text` 或 `get_document_info` 需要分块时，若 `parse_state == 'imported'`，在 `spawn_blocking` 中解析并按页/sheet/固定行窗写入 `doc_chunks`（含 CAS 存 chunk 全文 + `preview_text`），再更新 `parse_state='ready'` 返回内容。并发请求同一文档的首次解析用单飞锁（`tokio::sync::Mutex<HashSet<DocumentId>>` 或 per-doc `OnceCell` 状态标记，防两个并行 R0 工具调用同时对同一 PDF 重复解析两遍）。

#### 流式导出与分享（R2，优先系统确认闭环）

- **导出（`export_document(doc_id, suggested_name?)` / `export_file(vfs_path)`）**：
  1. core 预检源文件存在于 CAS 或 `/workspace`、`/scratch`（路径/ID 不合法直接返回模型错误，不弹窗）。
  2. 按 ADR §F.22“系统 Picker 确认闭环 **或** Once”原则：调 `bridge.save_file_picker(SavePickerRequest { suggested_name, mime_type })` 弹**系统另存为界面**（Android `ACTION_CREATE_DOCUMENT`、鸿蒙 `DocumentViewPicker` 保存模式）——系统 UI 强制用户当场挑选位置并确认文件名，取消返回 `ExportCancelled`（不是错误惩罚，是正常用户取消，如实告诉模型“用户取消了保存，未导出任何文件”）。
  3. 用户确认后桥侧返回 `target_token`（写句柄别名），core 打开源文件 `ReadStream`（本地 CAS/沙箱文件）与 `bridge.open_external_write(target_token)` 写流，64 KiB 分块拷贝 + sha256 校验累计字节 == 源字节数 → 关闭/flush 目标 fd（`sync_all`）→ 写 `audit_log`（`category='export', decision='system_picker_confirmed'`）→ 返回 `ToolOutputPayload::ok("已导出到用户选择的保存位置")`。
  - 全程不额外弹“是否允许导出”的内核审批卡（系统 Picker 已完成 `Once` 确认闭环，`resolution_source = 'system_picker'` 落审计日志）。
- **分享（`share_file` / `share_text`）**：调 `bridge.share_file(...)`（Android `ACTION_SEND` + `FileProvider` 临时只读 URI 授权 / `ACTION_SEND_MULTIPLE`；鸿蒙系统分享 Want）——**使用系统分享面板本身就是用户显式选择目标 App 的系统确认闭环**。
  - 注意 Android `FileProvider` 细节：CAS 文件位于 `files_dir`，分享时要通过 `androidx.core.content.FileProvider`（需在 Manifest 声明 `<provider>` 配 `FileProvider` `xml/file_paths.xml`，仅开放 `qaqh/share_cache/` 子目录而不是整个 `files_dir`！—— 配置 `FileProvider` 路径白名单时**只暴露专门用于分享的缓存目录** `cache_dir/qaqh/share_cache/`（或 `files_dir/qaqh/share/`），用软链或复制？不建软链，直接把待分享文件复制/硬链接到 `share_cache/` 后通过 `FileProvider` 授权该文件临时读权限，分享 Intent 带 `FLAG_GRANT_READ_URI_PERMISSION` + `ClipData` 兼容老机型；切勿把整个 `files_dir` 或根目录暴露给 FileProvider，否则任何拿到任意 URI 构造的接收方可能读到沙箱其他文件！`share_cache` 定期清理 24h 前文件）。这是 Android 文件分享最容易写错的泄密点，提前在 core/宿主契约里规定死。

#### Android fd 传递与所有权铁律（给未来宿主实现者的防坑契约，core 侧只收抽象流）

虽然当前只做后端核心，但 `PlatformBridge` 的契约设计必须保证宿主能实现**零大拷贝、零 OOM、零 double-close**：

1. **首选 `ParcelFileDescriptor.detachFd()` 路径（Android）**：
   - 读外部 URI：Kotlin 桥 `val pfd = contentResolver.openFileDescriptor(uri, "r") ?: throw ...` → `val fd = pfd.detachFd()`（调用后 `pfd` 内部 fd 置 -1，**Kotlin 侧绝对不再 close 这个 fd，也不包 `use {}` 块二次关闭**）→ 将 `fd`（int）经 JNI 传给宿主 crate 内部函数。
   - 宿主 crate（`qaqh-mobile-android`，允许局部 unsafe）用 `std::fs::File::from_raw_fd(fd)` 包装成唯一所有权的 `File`（带 `// SAFETY: fd 来自 ParcelFileDescriptor.detachFd()，所有权唯一移交本 File，无其他方持有或关闭该 fd` 注释），再包一个基于专用阻塞线程池执行同步 `File::read` 的 `AndroidFdReadStream` 实现 core 的 `ReadStream` trait。
   - **防 fd 数字复用事故**：`File` Drop 关闭 fd 后，该 fd 数字可能被操作系统立刻分配给后续打开的文件——因此任何缓存裸 int fd 延迟关闭的做法都是定时炸弹。规则写死：**裸 fd 只许在 JNI 边界传递一次、立即转成 Rust `File` 所有权对象；此后系统内只传 Rust 对象或句柄 token，永不缓存/二次关闭裸 int fd**。同时 core 的 `ReadStream` Drop 必须触发底层 `File` drop（在专用 IO 线程上关闭），保证 fd 及时归还（Android 对单进程打开 fd 数默认上限 1024，fd 泄漏会导致整个 App 后续打不开任何文件甚至 SQLite 崩溃！）。
   - 验收测试（未来宿主仪器测试）：循环导入 200 个文件（中途随机取消一半），断言 `/proc/self/fd` 打开 fd 计数回归基线（增长 ≤2），无 `EBADF` / double-close 崩溃。
2. **兜底分块流路径（处理不支持 `openFileDescriptor` 的虚拟 DocumentsProvider）**：
   - 若 `openFileDescriptor` 返回 null 或抛异常（某些网盘 DocumentsProvider 只支持流），Kotlin 桥用 `ContentResolver.openInputStream(uri)` 在协程/后台线程读 64 KiB chunk，通过**有界容量为 4 的阻塞队列（背压！队列满则 Kotlin 读线程阻塞等待，内存驻留上限固定为 `4 × 64 KiB = 256 KiB`）**喂给 `ReadStream`；取消时关闭 `InputStream` 唤醒阻塞读。严禁用 `ByteArrayOutputStream` 或 `inputStream.readBytes()` 全量缓存到 JVM 内存。
3. **鸿蒙 OHOS 路径**：
   - ArkTS 桥收到 Picker 回执后调 `fs.open(uri, fs.OpenMode.READ_ONLY)` 打开文件描述符，并用模块级 registry 持有该 File 对象直到导入完成（**防 Ability 销毁或局部 GC 关闭底层 fd**，对应 ADR §D.16“稳定模块级 bridge registry + 代次校验重绑，杜绝悬空引用”）。数据读取走 ArkTS `file.read` 分块（配 arrayBuffer 复用）传给 core 的 `ReadStream`，或在 Owner 真机验证 fd 跨语言生命周期后直接用 fd——首期推荐 **ArkTS `file.read` 分块流式读取 + 模块级句柄 registry 生命周期托管**（不用跨 NAPI 传裸 fd 所有权，close 责任清晰归属 ArkTS 侧的 `finally { file.close() }`），每条流读 chunk 前检查取消标志。导出同理用 `fs.open(targetUri, READ_WRITE | CREATE | TRUNC)` 分块写并 `close`。
4. **后台长任务包裹**：
   - 鸿蒙大导入/导出若预计耗时较长，按 ADR §F.21 用 API 21+ `startBackgroundRunning(context, ContinuousTaskRequest)`（配 `ohos.permission.KEEP_BACKGROUND_RUNNING`）包裹导入任务并传 API 26.0.1 `ProgressInfo` 更新进度，导入完成/取消立即停止长任务。权限属 normal 级白名单候选（§12 P-3 拍板）。
   - Android 本地内闪存复制通常秒级完成，首期 Android 导入在 core 异步 IO 线程跑 + UI 进度条（Replaceable 事件推送）；只有用户导入超大网盘文件且切后台时，若 OS 暂停进程导致流中断，core 如实把导入任务标 `Cancelled/Interrupted` 并提示重试，**不声明 `FOREGROUND_SERVICE_DATA_SYNC` 前台服务权限强行保活**（保持 Manifest 白名单最小，避免 Google Play `dataSync` FGS 审核声明负担）。若未来产品确需后台长时间云盘下载，再单开 ADR 加 FGS。

### 6.6 `fs/` 错误分类（返回给模型的强类型结果）

统一映射到 `ToolOutputPayload::error_with(code, message, retryable, hint)`，模型能据此自我修正而不是盲目重试：

| `code` | 场景 | `retryable` | 给模型的 `hint` 示例 |
| --- | --- | --- | --- |
| `invalid_path` / `path_outside_mount` / `mount_not_allowed` | 含 `..` 越界、`content://` 字符串、非白名单根、反斜杠/隐藏名 | `false` | “请使用 /workspace 或 /scratch 下的正斜杠路径，外部文件请传 doc_id” |
| `permission_denied` / `approval_denied` | 用户拒绝 R1 审批、Session 策略拒绝 | `false` | “用户未授权本次写入。请不要重试相同写入，可询问用户意图或改为在回复中给出内容” |
| `file_not_found` / `already_exists` | 路径不存在 / create 模式目标已存在 | `false` | 建议先 `fs_list` 查看目录 |
| `binary_file_not_text` | `fs_read` 读到二进制 | `false` | “PDF 请用 read_doc_chunk，图片请用 read_image” |
| `file_modified_since_read` | `expected_sha256` 不匹配 | `true` | “文件已变化，请先用 fs_read 重新读取最新内容再编辑” |
| `edit_match_not_unique` | `fs_edit` 的 `old_text` 匹配 0 次或多次 | `true` | 附匹配次数与前 80 字符附近定位线索（不泄露其他文件） |
| `file_too_large` / `quota_exceeded` / `insufficient_storage` | 超单文件上限/目录配额/磁盘不足 | `false` | 明确当前上限与已用额度，建议分段或换更小文件 |
| `unsupported_file_type` / `encrypted_document` / `macro_document_unsupported` | 魔数不支持 / 加密 PDF / .docm | `false` | 说明支持的格式与限制 |
| `external_read_failed` | Picker 授权过期/URI 不可读/Provider 异常 | 视情况（临时断开可 `true` 一次） | “外部文件读取授权已失效，请提示用户重新选择该文件导入” |
| `timeout` / `cancelled` | 超时或用户取消 | 视情况 | 取消时 `ToolStatus::Cancelled`，绝不标成功 |

---

## 7. 手机端“提权”与 R0–R3 审批状态机深度设计（`perm/`）

### 7.1 先厘清：桌面“提权”是什么，为什么手机上必须重造

桌面 `qaqh-engine` 里的“提权”（代码词 `escalate_reason` / `justification`，见 `session_loop.rs:556`、`tool_surface.rs:44`、`tool_execute.rs:125-127`）具体指：
- 工具 `exec_command` 带 `escalate_reason` 参数 → 请求**跳出 OS 进程沙箱（Landlock/Seatbelt/MXC）运行 shell 命令或联网** → 触发权限审批卡（`PermissionRequestView.justification` 注释原文：“模型主动请求提权时附带的提权理由”）→ 用户批准后该次命令以非沙箱方式执行；若开 `SkipPermissions` 档位（`PermissionLevel::SkipPermissions`），普通工具直接跳过审批。

在手机上照搬这套模型会出三个根本问题：
1. **没有可逃逸的子进程沙箱**：Agent 工具就跑在 App 自己进程里。所谓“给进程提权出沙箱”在 Android/OHOS 上等同于“获得别的 App 的数据/系统能力”，那不由 `sandbox-exec` 参数决定，而由 **Android 权限系统/签名 ACL/Shizuku/root** 决定。
2. **`PermissionLevel::SkipPermissions` 直接违反 ADR §F.20/§F.22**（“不给手机提供桌面 `skip-permissions` 等价后门”），且 `PermissionLevel` 的“read-only / workspace-write”三档是以“工作区代码目录”为中心的，不适合文档助手。
3. **桌面“审批供给范围 ≠ 授权生效范围”曾造成真实事故**（ADR-0089：8 次点“本对话默认允许/始终允许”有 6 次不生效，或按钮承诺了引擎兑现不了的授权；ADR-0074“未显示的范围不得生效”）。移动端屏幕小、按钮文字必须极短且精确，更要把供给与账本做成同一个事实源。

因此移动端把“提权”拆成**两个正交平面 + 一个调节因子**：

```text
工具能否实际执行 = 平面 A（内核授权：R0–R3 风险策略 + Grant 账本是否命中）
                 × 平面 B（OS 能力：该能力在 OS 层当前是否已授予 / 能否经系统 UI 闭环获得）
                 × 平面 C（生命周期/在场门：App 前台/后台/锁屏、生物识别在场确认是否满足）

任何一个平面不满足 → Fail-Closed 返回明确拒绝/挂起状态，绝不静默降级或伪造成功。
```

### 7.2 平面 A：内核 R0–R3 风险矩阵与授权账本（`perm/risk.rs`、`grant.rs`、`gate.rs`）

#### 风险等级与 `ActionPlan`（内核纯函数计算，模型参数绝不可指定风险等级）

每个工具实现纯函数 `fn plan(&self, params: &P, fs: &MobileFsView) -> Result<ActionPlan, ToolRunError>`（同步、无副作用、可单元测试；文件存在性/diff 预检等只读探查可在预检阶段做）：

```rust
pub struct ActionPlan {
    pub risk: RiskTier,
    pub action_summary: String,         // 审批卡主标题，人话描述具体动作（如“在 /workspace/notes 下新建 todo.md”）
    pub consequence: String,            // 放行后果说明
    pub target_label: Option<String>,   // 目标对象（规范化虚拟路径/文档名/URL host）
    pub diff_preview: Option<String>,   // 写操作 diff 预览（内核生成）
    pub grant_target: GrantTarget,      // 决定 Session 授权能记住什么粒度
    pub os_requirements: Vec<OsRequirement>, // 需要的 OS 运行时权限/特殊能力（首期大多为空）
    pub confirmation: ConfirmationRoute,// 确认路径：Auto / KernelCard / SystemPicker / SystemShare / UserSettingsDeepLink
    pub require_user_presence: bool,    // 是否需生物识别/锁屏密码在场确认（敏感操作）
}
```

- 工具的 `P` 参数结构体统一加 `#[serde(deny_unknown_fields)]` 且**没有任何 `alias`**；若模型传 `risk: "r0"`、`approved: true`、`permission_level` 之类字段，`deny_unknown_fields` 直接拒收返回 `invalid_arguments`——**从反序列化层面堵死模型伪造“已批准”字段**。
- 可选暴露 `reason: Option<String>`（即桌面 `justification`/`escalate_reason` 的移动等价物）给 R1/R2 工具参数：**它只是显示在审批卡上的“模型说明”（例如“用户要求把总结存成笔记”），内核绝不根据它调整 `risk`、不跳过审批、不放宽 `GrantKey` 匹配**。UI 展示时明确标注“模型理由：……”（与系统计算的风险/后果视觉区分，防模型写“这很安全不用管”误导用户）。
- 工具面过滤（吸收桌面 `tool_surface.rs` 按能力过滤参数思想）：当模型不支持视觉时不暴露 `read_image`/`render_pdf_page`；当某外部能力未在产品设置开启时相关工具不注册；**R3 敏感工具首期未实现就不注册**（ADR Phase 1-A 明写“未实现的 R3 敏感工具不注册假壳”）。

#### `ApprovalScope` 与 `GrantKey`（严格兑现 ADR-0089 “供给范围 = 生效范围”）

- 本地枚举 `ApprovalScope { Once, Session }`（刻意不设 `Persistent` 变体，从类型上让“跨重启永久允许”无法被编译出来；UI 答复 DTO 里若客户端传来字符串 `"persistent"` 反序列化直接失败或由 `effective_answer` 收敛拒绝——用 `ApprovalScope` 枚举反序列化未知 `"persistent"` 直接报错 + `respond_approval` 内部再按 `offered` 收敛双保险）。
- `GrantTarget` 决定某次审批**能不能被 `Session` 记住**以及记住的精确键 `GrantKey`：

| 动作类型 | `Once` 供给 | `Session` 供给（“本会话内允许”） | `GrantKey` 精确匹配规则 |
| --- | --- | --- | --- |
| R0 只读 | 无需审批，自动执行 | 无按钮 | — |
| R1 新建文件 `fs_write(create)` / `fs_mkdir` | ✅ | ✅ 可供给：“本会话允许在 `/workspace/notes` 目录新建文件” | `GrantKey::FsCreateDir { dir: 规范化虚拟目录路径 }`：命中条件为“目标文件父目录 == 授权目录（或授权目录为其祖先，按 **`Path::starts_with` 组件级前缀**比较，非字符串 `starts_with`，`/a/b` 绝不匹配 `/a/bc`）且本次是纯新建非覆盖” |
| R1 覆盖/编辑已存在文件 `fs_write(overwrite)` / `fs_edit` | ✅ | ⚠️ 仅对**同一具体文件**供给：“本会话允许修改 `/workspace/notes/todo.md`” | `GrantKey::FsModifyFile { canonical_vfs_path }`：精确相等才命中，绝不按目录泛化到同目录其他文件 |
| R1 删除 `fs_delete` | ✅ | ❌ **只给“允许本次 / 拒绝”**（删除不可逆，不给 Session 记忆） | 不生成 Session 键 |
| R2 系统 Picker 导出 / 系统分享面板 | 系统确认闭环（每次系统界面确认） | ❌ 禁止跨应用副作用记忆 | 不经 Session 账本，每次弹系统界面 |
| R2 白名单 URL 打开 `open_url` | ✅ | ❌ 只给 `Once`（每次 URL 参数不同，ADR §F.22 跨边界只 Once） | 不生成 Session 键 |
| R3 敏感个人数据（未来） | ✅（每次，附范围与理由） | ❌ 永远只给 `Once`（ADR §F.22） | 不生成 Session 键 |
| 生物识别高敏门 `require_user_presence` | ✅ | ❌ 每次 | 不生成 Session 键 |

- **`effective_answer(offered, requested)` 收敛（ADR-0089 第 4 条）**：
  - UI 提交审批答复 `respond_approval(approval_id, requested: RequestedDecision)` 时，内核不轻信 `requested.scope`：
    1. 在 `approvals` 表查出该 `approval_id` 落库时持久化的 `offered_json`（本次实际展示给用户的按钮选项）；
    2. 若 `requested` 对应的按钮不在 `offered_json` 里（例如恶意/陈旧 UI 构造了 `scope: "session"` 但本次只供给了 `Once`），内核**自动收敛为本次批准的 `Once`（若批准意图明确）或拒绝**——与 ADR-0089 一致：“请求了更宽作用域的客户端仍完成本次批准，但不会被记住任何未承诺的授权”；同时持久化的 `InteractionResolution` 记录**收敛后**的真实 `resolved_scope` 与 `resolution_source`。
  - `GrantOffer` 列表、`action_summary`、按钮文案全部由同一个纯函数 `build_offers(&ActionPlan) -> Vec<GrantOfferView>` 生成（单一事实源，UI 只负责渲染 `offer.label` / `offer.description`，不自己拼“始终允许”按钮）。

#### `GrantStore` 生命周期（Session 内存账本，重启即失效 = fail-safe）

- 存在 `SessionActor` 内存中：`HashSet<GrantKey>`。
- 生命周期 = **当前会话在本次 App 进程内的生命周期**（**不在 idle actor 卸载时意外丢失**：Session Actor 若有 Session Grant 或 pending turn，闲置回收计时器不得回收它；只有用户显式归档/结束授权或进程退出才清空）。这一点比桌面 ADR-0089 L43“会话闲置卸载后 Session 授权静默丢失”做得更好——通过 Actor 存活保护兑现按钮承诺。
- UI 设置/会话菜单提供“查看并清除本会话已授权项”入口，让用户随时一键收回（点击后立即清空 `GrantStore`，后续同类调用重新弹卡）。
- 进程重启后 `GrantStore` 为空 → 重新向用户请求授权（fail-safe 方向：宁可多问一次，绝不跨进程复活旧授权）。

#### 审批门执行时序与并发安全（`perm/gate.rs`）

内核审批门用**状态机 + 先落库后通知 + 票据化执行**实现，不采用桌面 `InteractionBroker` 那种 Actor 外部散放 `Mutex<HashMap<(String,String), oneshot::Sender>>` 的方式（桌面 `interaction_broker.rs` 里注册、取走、清理分散在多处 Mutex，存在“取消了但 sender 仍在 map”或“重启后 UI 卡片找不到 sender”的一致性问题）。移动端把 pending 审批表**直接放在 `SessionActor` 状态里**，`approvals` 表做持久化镜像：

1. **预检与落库（原子先于展示）**：
   - 模型 `ToolCall` 解析与 `plan()` 通过后，生成 `ApprovalId`（ULID）与 `params_fingerprint = sha256(canonical_json_of_validated_params)`（键排序规范序列化或直接对规范化后的结构化参数做确定性编码后哈希）。
   - 先把 `ApprovalRecord { state: Pending, offered_json, params_fingerprint, expires_at_ms, ... }` **写入 SQLite `approvals` 表并提交成功**，然后才通过事件 Hub 发出 `ApprovalRequested` Reliable 事件。这样手机即使在推送卡片瞬间断电重启，重启恢复也只会把它扫出来标 `Expired` 通知 UI 关闭，绝不会出现“UI 上有卡、DB 里无记录”。
   - 同时 Actor 内 `pending_approvals: HashMap<ApprovalId, PendingApprovalEntry>` 登记条目（记录 `tool_call_id`、`turn_id`、`params_fingerprint`、`resolved` 标志）。
2. **模态串行化（单屏一次只挂一张需用户决策的卡）**：
   - 手机屏幕一次只能清晰处理一张审批/权限弹窗。虽然同批模型可能返回 3 个 R1 工具调用，内核**逐个串行裁决需审批的项**（由 `tools/batch.rs` 的 R1/R2/R3 串行调度天然保证；若有多个会话同时弹审批卡，`api` 层用一个全局 `ApprovalPresentationLock`（tokio `Mutex<()>`，持锁范围只覆盖“发出卡片到该卡被应答/过期/取消”这一段异步等待——注意这是 tokio Mutex 允许跨 await 持锁且仅短期逻辑临界区，或者更干净：**审批请求经一个全局有界队列由 `ApprovalCoordinator` 单任务逐个发给用户，应答后出队下一个**，彻底避免“一个会话取消时连坐释放锁让另一个会话的卡瞬间弹到当前卡上”的视觉错乱！）。
   - **推荐 `ApprovalCoordinator` 单任务队列方案**：全局一个 `ApprovalCoordinator` 任务维护 FIFO 待展示队列，同一时刻只向 UI 推送一个“当前前台审批卡”（其余在队列里的卡片以 `state = queued` 状态展示在会话列表角标里，轮到它才激活按钮）；会话取消/超时直接把对应项从队列移除并标记 `Cancelled`，不会占住弹窗位置。这既防并发弹窗轰炸，又保证多会话并行时互不吞卡。`approvals` 表 `state` 可增加 `queued` 状态（或 `pending` 统一表示未决，内存标记是否已出队展示——为简单起见 DB `state` 统一用 `pending`，`offered_json` 不变，UI 用 `ApprovalCardView.presentation_state: Active | QueuedBehind` 展示）。
3. **挂起等待（`select!` 多分支同时裁决）**：
   - 当前审批任务同时 await 四个信号（`biased` 优先检查取消）：
     - `cancel_token.cancelled()`（用户点了停止回合 / 会话被删除 / 进程退出中）→ 终态 `Cancelled`；
     - `lifecycle_rx` 收到 **App 进入后台 / 锁屏**（平面 C 规则，见下）→ 按风险等级策略处理；
     - `tokio::time::sleep_until(deadline)` 超时 → 终态 `Expired`；
     - 应答邮箱 `approval_answer_rx`（Actor 收到 `respond_approval` 命令后路由给对应 pending entry）→ 按 `effective_answer` 收敛。
4. **生命周期/后台/锁屏策略（手机特有的防盲批防线）**：
   - 场景：模型在后台发起一个工具请求审批，用户不在屏幕前；或用户锁屏后手机放口袋，卡一直在等。更危险的是切后台时系统自动行为。
   - 定稿规则：
     - **App 退到后台 / 锁屏事件到达**（由宿主 `MainActivity` `onPause`/`onStop` 或鸿蒙 `onForeground`/`onBackground`/`onWindowStage` 生命周期回调经桥送入 core，不依赖不可靠的轮询）：
       - 尚未向用户展示的队列中审批与正在展示的 **R2/R3 审批**：若 30 秒宽限内未回前台 → 自动置 `Expired`（`resolution_source = "background_expiry"`，UI 卡片自动撤下显示“因应用转入后台已失效，未执行任何操作”）。
       - 正在展示的 **R1 沙箱写审批**：可保留至原 `expires_at_ms`（默认自创建起 **5 分钟** 硬上限），但**后台期间绝不自动批准、绝不执行任何外部 IO**。若 App 进程被系统回收杀死，重启恢复按 §4.5 统一标 `Expired` + `crash_recovery`。
     - 提供 `ApprovalRequest` 有效期默认 `5 分钟`（硬编码上限，不能由模型参数指定更长）。超时自动 `Expired` 且把结果作为拒绝错误返回给模型（若回合还没被取消，模型收到“用户未及时确认，操作已过期未执行”后应结束或询问用户，不能无限重发弹卡轰炸——在回合内加保护：**同一会话连续 2 次审批被 `Expired` 或 `Denied` 后，本回合后续所有非 R0 写/外部工具直接短路返回拒绝**，不再继续弹卡骚扰用户！这是一个很贴心的防骚扰闸，尤其防止模型“换个参数再试一次”循环弹窗）。
5. **幂等应答与迟到应答处理**：
   - 用户点批准/拒绝后，在同一个 SQLite 事务里执行 `UPDATE approvals SET state=?, resolved_scope=?, resolution_source='user', resolved_at_ms=? WHERE approval_id=? AND state='pending'` 并检查受影响行数：
     - 行数 == 1 → 提交成功，从 Actor `pending_approvals` 移除并发 `ApprovalResolved` 事件给所有订阅 UI（多端/多窗口同步把卡片变成已决态），再唤醒挂起的工具执行。
     - 行数 == 0（已被超时/取消/先前点击解决）→ **幂等返回 `Err(CoreError::StaleInteraction { approval_id })`**，UI 收到后刷新该卡片为最终状态，**绝不重复执行工具**（防用户连点两下“允许”触发两次导出/两次写入）。
   - 若 `params_fingerprint` 与当前待执行参数指纹不一致（任何内部 bug 或恶意重放导致参数被换）→ 判 `permission_params_mismatch` 失败关闭，不执行。
6. **一次性执行票据 `ExecutionTicket`（防审批与执行分离后的 TOCTOU）**：
   - 审批通过后不直接返回 `bool`，而是产出不可伪造的 `ExecutionTicket { tool_call_id, approval_id, params_fingerprint, scope, issued_at_ms, consume_once: bool }`（内部私有字段、不可由外部 crate 构造）。
   - `ToolRuntime` 只接受 `ExecutionTicket` 作为执行凭证，执行时核对 `ticket.tool_call_id == ctx.call_id` 且 `sha256(params) == ticket.params_fingerprint`；`Once` 票据执行一次后立即作废。`R0` 自动生成内部票据（不经过审批卡）。
   - 副作用写入/导出的真正落盘动作由 `fs/`/`PlatformBridge` 校验票据上下文中的目标范围（例如 R1 Session Grant 只允许写授权目录内，即使票据签发后 VFS 挂载映射也不会改变——挂载表是静态启动时确定的，进一步消除路径映射 TOCTOU）。

### 7.3 确认路径路由与“系统 UI 委托优于权限申请”原则

把工具的外部副作用分为两类确认路径（对应 `ActionPlan.confirmation: ConfirmationRoute`）：

| `ConfirmationRoute` 变体 | 适用场景 | 用户交互次数 | 审计 `resolution_source` |
| --- | --- | --- | --- |
| `Auto` | R0 只读无副作用 | 0（无弹窗） | `auto_r0` |
| `KernelCard` | R1 沙箱写/编辑/删除、R2 白名单 URL 打开、未来 R3 读取（即便同时需 OS 权限，也先弹内核卡讲清范围） | 1 次内核审批卡（若后续还需 OS 权限则紧接 1 次系统权限框） | `user` |
| `SystemPicker` | 导出文件到外部（Save Picker）、导入文件到沙箱（Open Picker） | 1 次系统 Picker 界面（用户选位置点确认即批准） | `system_picker` |
| `SystemShare` | 系统分享面板 | 1 次系统分享面板（用户选目标 App 点发送即批准） | `system_share` |
| `UserSettingsDeepLink` | OS 能力处于需跳系统设置页开启的特殊状态（见 §7.4） | 内核说明卡（只给“取消/继续”或 UI 按钮由用户点）→ 系统设置页用户手动操作 → 返回 App 点“继续” | `user` + `os_capability` |

**核心设计原则：“系统 UI 委托（Delegation to System UI）优于申请 OS 权限（Permission Acquisition）”**——能用系统提供的、由用户当场确认的系统界面完成的能力，绝不向系统申请持续性的敏感权限。这不仅最符合 ADR §F.20“Picker 优先、最小 OS 权限声明”，还能大幅减少上架审核问询与权限弹窗。

| 用户/模型想做的事 | ❌ 危险的重权限方式（不采用） | ✅ 系统 UI 委托方式（内核推荐路径） | 平台接口与权限代价 |
| --- | --- | --- | --- |
| 导入外部文件/图片给 AI | 申请全盘读写/`MANAGE_EXTERNAL_STORAGE`/鸿蒙受限下载目录 ACL | `ACTION_OPEN_DOCUMENT` / `DocumentViewPicker(context)` / 系统 Photo Picker | **0 运行时存储权限**；回执立即流式拷沙箱 |
| 保存结果到手机某处 | 写公共目录权限 | `ACTION_CREATE_DOCUMENT` / `DocumentViewPicker` 保存模式 | **0 存储权限**；系统界面即确认 |
| 把文件/文本发给别人或其他 App | 后台静默发送 | `ACTION_SEND` 系统分享面板 / 鸿蒙系统分享 Want | **0 额外权限**；系统面板即确认 |
| 创建日历提醒（未来可选工具） | 申请 `READ_CALENDAR`/`WRITE_CALENDAR` 后后台静默写库 | `Intent.ACTION_INSERT` 带 `CalendarContract.Events` 预填标题/时间/备注，跳系统日历新建页由用户点保存（鸿蒙对应系统日历 Want 若支持则同理念，需鸿蒙实测 API 支持情况再注册） | Android **0 日历权限**；内核标 R2 + 系统 UI 闭环（`SystemPicker` 同类语义），`Once` |
| 拍照插图（后续若加） | 申请 `CAMERA` 权限内嵌相机 | 系统相机拍摄 Intent（输出到 `FileProvider` 临时文件） | **0 `CAMERA` 权限**（ADR §F.21 已明确此方向） |
| 分享网页/URL 给用户看 | 模型直接静默拉隐藏浏览器或声明 `intent:` 拉起任意组件 | `https://` 白名单 URL + 内核 `Once` 审批卡（显示解析出的真实 host 防钓鱼）→ 系统 `ACTION_VIEW` | `INTERNET` 已有；无额外权限 |
| 导出 .ics 日历文件 | 同上日历权限 | 在 `/workspace` 生成标准 iCalendar `.ics` 文本（纯 Rust 格式化）→ 走 `export_document` Save Picker 或分享面板 | **0 日历权限**，且跨平台完全一致！（首期若想覆盖“设提醒”需求，导出 `.ics` 是最干净的双端通用 R2 方案，优于直接绑平台日历 API） |

> 强烈推荐首期“设提醒/日程类”诉求用**生成 `.ics` 文件并走 Save Picker / 系统分享**承接（纯 Rust 几十行格式化即可，无平台分叉、无权限），不在首期引入系统日历 `ACTION_INSERT` 的平台差异与自动化测试复杂度。上面表格把它列为未来可选对比项，首期工具清单（§8.4）保持最小。

### 7.4 平面 B：OS 能力与运行时权限状态机（`perm/os_cap.rs`）

平面 B 管的是“**操作系统允不允许本 App 做这件事**”。它与平面 A 的关系必须是：
- **平面 A 批准 ≠ OS 权限已授予**（用户在内核点了“允许读通讯录”，OS 运行时权限还没授予，直接去读照样 `SecurityException`）。
- **OS 权限已授予 ≠ 平面 A 放行**（用户此前在系统设置里给过 App 通知权限，不代表模型每次发通知都不用经过内核 R2 规则；同理若未来用户开了特殊能力，也不能绕开模型动作的内核门）。
- **无模型的“盲弹权限框”**：内核只在用户刚批准了需要该能力的具体动作（或用户在设置页主动拨动某开关）后，**紧接着**调 OS 运行时权限申请——用户能清楚理解“为什么现在弹这个权限框”。严禁 App 一启动就连续弹权限申请，也严禁模型后台静默触发无前置说明卡的 OS 权限弹窗。

#### 能力枚举（封闭集，编译期明确，首期只用其中最小子集）

```rust
pub enum OsCapabilityKind {
    // 无运行时权限、仅需系统确认闭环的能力（基准）
    SandboxStorage,       // App 内部沙箱读写（恒 Granted）
    SystemPicker,         // SAF / DocumentViewPicker / Photo Picker（恒可用，结果看用户是否选）
    // 运行时权限（按实际工具需求声明）
    PostNotifications,    // Android 13+ POST_NOTIFICATIONS；用于导出/长任务完成通知（用户开启提醒后才请求）
    // 鸿蒙剪贴板特殊说明：READ_PASTEBOARD 不在内核 OsCapabilityKind 中！
    // 模型不提供 read_clipboard 工具；用户粘贴走系统 UI 输入路径（§7.5）
    // 以下仅作未来 R3/扩展接口的类型槽位，首期对应工具不实现、Manifest 不声明权限：
    ReadContacts,         // 未来 R3（槽位定义保留在文档说明，代码里若首期不用就不建变体以免 dead_code 门禁报 unused）
}
```

> 注意 `gate-10`：“`dead_code` 只减不增”。所以**代码里 `OsCapabilityKind` 只定义首期真实会用的变体**（如 `SandboxStorage`、`SystemPicker`、`PostNotifications`——若首期连通知桥也不接，就只留前两个）；未来加通讯录工具的那个 PR 再增加 `ReadContacts` 变体并同步实现桥与测试。本文档写未来扩展用表格说明即可，不在代码里预铺未使用的枚举变体。**同理适用于所有 trait 方法与字段：不预写死代码占位**。

#### 状态机

`bridge.check_capability(kind) -> Result<OsCapabilityState, BridgeError>` 返回：

- `Granted`：OS 已允许 → 平面 B 通过。
- `CanRequestRuntime`：可弹标准运行时权限对话框（Android `ActivityCompat.requestPermissions`；鸿蒙 `requestPermissionsFromUser`）→ 平面 A 已批准后调 `bridge.request_capability(kind)`（**必须带超时和取消**，且桥侧处理 Android `ActivityResultLauncher` 与 OHOS 回调 promise 的一一对应，返回 `Granted | Denied { can_ask_again: bool }`）。返回 `Denied` 则工具立即返回 `os_permission_denied`（`retryable = false`），提示用户在系统设置开启，本回合不再自动重复弹。
- `DeniedPermanently` / `RequiresSettings`（Android “不再询问”勾选后拒绝、或特殊权限如精确闹钟/通知在部分 OEM 需跳专门设置页）：**模型工具绝不直接跳系统设置页**！工具立即返回结构化结果：
  - `ToolStatus::Error` / 部分 `partial`？不，主状态用 `Error`（或 `ToolStatus` 保持 `Error` 表示未执行成功）+ `error.code = "os_permission_settings_required"`，`hint` 写给模型：“请告诉用户需要在系统设置中开启 XX 权限，界面卡片已提供开启按钮，用户完成后可再次发送指令”。
  - 同时 `ToolOutcome.ui` 携带 `UiActionHint::OpenCapabilitySettings { capability }`，GPUI 工具卡渲染一个 **“去系统设置开启”按钮**（**由用户手指点击触发**，GPUI 调 core `open_capability_settings(capability)` 命令 → 该命令是用户本人发起的 UI 命令，core 直接调 `bridge.open_capability_settings(capability)` 深链跳转，**不需再弹一张内核审批卡**——用户点“去设置”本身就已经是明确的人为意图，再弹一次“确定要去设置吗”纯属啰嗦）。
- **用户从设置页切回 App 后的闭环（零轮询、零空挂 HTTP）**：
  - 工具因权限不足返回后，当前模型回合正常结束（模型用自然语言告诉用户“需要开启权限，点卡片按钮去开启，好了告诉我继续”），**不把网络 SSE 流或后台 tokio 任务挂着干等用户改设置**（用户可能在系统设置里停留 10 分钟，手机还会杀后台网络连接）。
  - 同时 core 记录该会话的 `pending_user_hint`（非阻塞提示状态，重启可清）；宿主 `onForeground`/`onResume` 回调触发时，core 异步重新 `check_capability(kind)`（事件驱动，**不用 `thread::sleep` 轮询**）——若发现权限已变为 `Granted`，更新 UI 卡片状态为“权限已就绪”并弹轻提示/提供“继续刚才的任务”按钮（或自动把用户最初的目标作为一条明确的用户确认输入入队——**推荐点击“继续”按钮由人确认**，不替用户自动重发可能已过期的指令）。
  - 这样跨设置页切换经过：跳设置（App 后台）→ 用户修改 → 回前台（进程可能被系统杀掉重建！）都能正确工作：即便进程被杀重建，工具结果早已落库在会话历史里，用户回来后点“继续”就是基于完整持久化历史的新一轮请求，毫无内存悬空状态依赖。这比“挂起一个 oneshot 在内存里死等设置页返回”鲁棒得多。

### 7.5 剪贴板、通知读取与后台保活的明确取舍（手机特化避坑）

1. **剪贴板**：
   - 鸿蒙 `READ_PASTEBOARD` 需 ACL 受限签名 Profile（评估报告 §4.4 P0 风险），Android 10+ 禁止后台应用读剪贴板、Android 13+ 读剪贴板系统弹隐私提示。若允许模型调 `read_clipboard` 工具，轻则触发系统警告让用户以为 AI 在偷看密码，重则直接失败。
   - **定稿：首期不注册任何模型可调用的 `clipboard_read` 工具**。输入框粘贴是**用户显式动作**：优先走平台系统粘贴入口（鸿蒙若 `DefaultXComponent` 内嵌原生安全 `PasteButton` 与 GPUI 层叠位置校准可行，由 Owner 在鸿蒙轨道验证；若不行，提供一个轻量原生输入弹窗或系统分享/Intent 传文本入口——具体 UI 路径由 GPUI UI 轨道落地，core 只接收最终作为 `User` 消息文本的字符串）。core 侧无需为剪贴板做任何存储，只在 `PlatformBridge` 定义可选的 `clipboard_write_text(text)`（用于审批卡/代码块一键复制按钮，写剪贴板一般无需受限权限；若平台写剪贴板也有限制，失败如实提示复制失败）。这样**core 不声明 `READ_PASTEBOARD`，也避开评估报告里的 ACL 上架死结**。
2. **通知**：
   - 读取通知内容永久禁止（ADR §F.22）。
   - 发送通知仅用于本地长任务/回合完成提醒（用户主动开启开关时才调 `request_capability(PostNotifications)`；通知内容只显示通用文案如“文档处理已完成”，**不把私密对话摘要或文档原文写进系统通知栏**防锁屏泄密，点击通知通过深链打开对应 `session_id` 界面）。
   - 前台运行时不发打扰横幅（只有 App 在后台且任务完成才发；App 在前台直接更新会话卡片）。通知点击冷启动拉起 `MainActivity` 时携带的 `session_id` 参数要校验是已存在的会话 ID，不存在则打开默认会话（防外部伪造 Intent extra 触发异常崩溃——Android 任何外部 App 都能尝试向 exported Activity 发 Intent，因此 `MainActivity` 若非必要不声明 `android:exported="true"`，仅 Launcher intent-filter 必须 exported 时，`session_id` extra 严格做白名单/存在性校验，忽略一切未识别 extra！这条是 Android 组件安全基本功）。
3. **后台保活跑模型循环**：
   - 按 ADR §F.21“不滥用后台保活跑常驻模型循环”：模型回合主要在用户前台交互时跑。若用户切后台，**不强行申请唤醒锁死跑长循环**：已在流式输出的回合允许在其 TCP 尚未被系统断开前尽力完成并在完成时发一条本地通知（切后台后给当前回合设一个宽限软上限，如 60 秒内未完成则主动取消该回合或保存断点提示用户回前台继续——具体宽限策略做成 `CoreConfig.background_turn_grace_secs` 默认 `60`，避免手机锁屏放口袋还在后台跑几十轮工具调云端烧流量）。
   - **重要**：后台宽限期内若模型请求**新的 R1/R2/R3 审批或系统 Picker**，平面 C 规则直接拒绝/过期该审批，**绝不在后台执行任何写沙箱外的动作**（后台纯只读 R0 工具如 `read_doc_chunk` 可以继续执行并把结果推进下一轮，但下一轮的模型请求若超过后台宽限期同样停止）。

### 7.6 生物识别 / 用户在场确认门（Fail-Closed，绝不回退 Noop）

- 契约：`PlatformBridge::confirm_user_presence(request: PresenceRequest) -> Result<PresenceOutcome, BridgeError>`：
  - `PresenceRequest { reason_text: String, allow_device_credential: bool }`。
  - `PresenceOutcome`：`Confirmed` 或 `Denied { reason: PresenceDenialReason }`（取消、超时、认证失败次数超限、无可用硬件且禁用了锁屏密码兜底）。
- Android 实现（宿主层）：`BiometricPrompt` + `PromptInfo.Builder`（`setAllowedAuthenticators(BIOMETRIC_STRONG | DEVICE_CREDENTIAL)`——允许设备锁屏密码/PIN 作为强认证兜底，这不是“降级到无认证”，而是 Android 官方认可的强认证方式）；仅当用户显式设置“只允许指纹/人脸，不允许锁屏密码”时设 `BIOMETRIC_STRONG`（注意 API 30+ `setDeviceCredentialAllowed` 旧方法已废弃，禁 deprecated API）。回调 `onAuthenticationSucceeded` 才返回 `Confirmed`；`onAuthenticationError`（用户取消/系统取消/锁屏）与 `onAuthenticationFailed` 达到终止条件都返回 `Denied`。**严禁**在桥或 core 写“无传感器就自动 Ok(true)”的测试残留逻辑（`NoopAuthenticator` 后门）；测试桩用显式 `MockPlatformBridge` 配置返回值，生产 `Mock` 代码不进 release（`#[cfg(test)]` 或独立 `test-support` feature 不启用）。
- 鸿蒙实现（宿主层）：`@kit.UserAuthenticationKit` 的 `userAuth`（`AuthParam` 指定 `AUTH_TYPE_FACE`/`FINGERPRINT`/`PIN`，按所需安全等级设 `authTrustLevel = AuthTrustLevel.ATL3`），校验返回结果成功才视为 `Confirmed`；`PIN` 允许作为设备凭据兜底，取消/失败均 `Denied`。
- **core 侧强制规则**：生物识别失败、桥返回 `Err`、超时（默认 60 秒）一律视为拒绝，工具不执行；即便工具已有 `Session` Grant，只要 `ActionPlan.require_user_presence == true`，**每次都要过 `confirm_user_presence`**（生物识别门独立于 R 级 Grant 账本，不被 Session Grant 短路）。
- 首期 `require_user_presence = true` 用于哪？首期工具默认不强制每次弹指纹打断体验；把它作为**用户可选的“高敏保护开关”**：开启后，导出原件（`export_document`）与打开外部链接等高敏 R2 动作在系统确认前要求一次在场验证（或者仅对 R3 未来工具强制）。默认设置里留给 Owner 拍板（§12 P-4）。

### 7.7 BYOK 密钥安全分层（移动 Keystore / Asset Store 特化）

- **Android 桥侧推荐实现（不引老库 `androidx.security:security-crypto`）**：
  - 直接用 JDK 标准 `KeyStore.getInstance("AndroidKeyStore")` + `KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")` 生成一把 App 专属 AES-256 主密钥（`setBlockModes(BLOCK_MODE_GCM)`、`setEncryptionPaddings(ENCRYPTION_PADDING_NONE)`、可选 `setIsStrongBoxBacked(true)` 在设备支持且失败时显式记录并回退普通 TEE——StrongBox 不支持是正常硬件差异，可记录日志后建非 StrongBox key，**但绝不能静默退回不加密明文**）。
  - `setUserAuthenticationRequired(false)` 用于**模型调用主密钥**（理由：后台流式模型请求的中途工具轮次、用户切后台完成导出等场景屏幕可能已熄灭，若主密钥绑定“每次使用必须指纹”，模型第二轮工具调用会直接抛 `UserNotAuthenticatedException` 导致回合莫名失败）。
  - 加密 envelope（`IV(12B) || ciphertext_with_tag`）写入 `noBackupFilesDir/qaqh/secrets/<alias>.enc`（`Context.getNoBackupFilesDir()` 下的文件**不会被 Auto Backup 上传云**）。core 的 `SecretVault` trait 只暴露 `put_secret(alias, secret)` / `get_secret(alias)` / `delete_secret(alias)`，core 不知道磁盘路径，由 Android 桥读写该目录。
- **鸿蒙桥侧**：直接用系统 `@kit.AssetStoreKit`（`asset`）存储凭据：`Tag::ALIAS` 存 alias，`Tag::SECRET` 存 Key 字节，`Tag::ACCESSIBILITY` 选 `devicePassword`（设备解锁密码级别，平衡后台可读性与安全性，官方 Asset Store 默认推荐档位之一）或 `unlocked`（亮屏解锁后可读）——由 Owner 鸿蒙桥实测后台锁屏续调场景选定并在桥注释写明；`Tag::IS_PERSISTENT` 生命周期随应用卸载清除，符合包名全新身份无迁移原则。
- **敏感内存处理**：core 从桥取出 `String` 形式的 Key 后，构造完 `ProviderConfig` 发起请求，本次局部副本用完即释放；中间临时缓冲（如 base64 解码 Key 的 `Vec<u8>`，若有）用 `zeroize::Zeroizing` 包一层 Drop 清零。日志/审计/DB 序列化绝不打印 `secret_alias` 对应值。

### 7.8 未来高危提权通道全景与隔离边界（不在首期实施，但架构预留好“不污染内核”的接口位置）

很多用户说“手机 Agent 的提权”时，心里想的是**让 Agent 能操作别的 App（点屏幕、自动填表、读微信/支付宝页面、执行系统命令）**。这与首期文档助手是**两个量级**的能力，必须把事实、平台限制与架构边界讲清楚，供 Owner 判断未来路线：

| 提权通道 | 平台与所需凭据 | 能做什么 | 硬限制与上架/审核风险 | 首期立场 |
| --- | --- | --- | --- | --- |
| **无障碍服务 `AccessibilityService`** | Android：用户在系统设置手动开启无障碍服务（绑定本 App 的 `AccessibilityService` 子类） | 读其他 App 界面节点树（`AccessibilityNodeInfo`）、模拟点击/滑动/`ACTION_SET_TEXT`、全局返回/ Home | ① **Android 13+ 受限设置（Restricted Settings）**：侧载 APK（非 Play 商店安装器安装）的敏感权限/无障碍开关默认被系统**锁灰**，用户必须手动进“应用详情 → 右上角菜单 → 允许受限设置”才能开（国产手机 ROM 策略更严，部分需额外确认）；② 声明无障碍服务必须写隐私政策、在 Play 控制台做**无障碍用途声明审核**（非辅助残障人士用途需明确声明并获用户显著同意），华为/小米等国内商店同样严查；③ 用户可随时关服务、服务进程可能被系统回收重绑，连接状态异步 | **首期不做**（不声明 service、不加 Manifest、不注册工具）。若未来做“手机操控 Agent”另立专项 ADR |
| **通知监听 `NotificationListenerService`** | Android 特殊访问（跳设置开启） | 读其他 App 推送通知文本 | ADR-0106 §F.22 **明文永久禁止读取通知内容** | **永久禁止** |
| **Shizuku（Binder 桥到 shell UID 2000）** | Android：需设备已装 Shizuku 且通过无线调试配对激活或 root 启动；App 声明 `moe.shizuku.manager.permission.API_V23` 并向 Shizuku 申请授权 | 以 shell（UID 2000）权限调 Binder 隐藏 API、读部分外部存储、执行 shell 命令（UID 2000 不是 root，但权限远大于普通 App UID） | 依赖第三方管理器 App 在场且服务存活；重启手机后未 root 机器 Shizuku 失效需重新激活；跨进程 Binder 调用若用裸 shell 执行命令将直接击穿 `fs/` 和 R1 审批边界；引入 Shizuku SDK（需查最新 stable 与许可证/包名） | **首期不做**；严禁借 Shizuku 偷偷开 shell 旁路 |
| **Root（`su` / Magisk）** | Android：设备已解锁刷机获取 root，Magisk/KernelSU 弹窗给用户授权本 App root | 几乎无限制（读写任意 App 私有目录、改系统设置、注入输入） | 只覆盖极少数 root 玩家设备；Magisk 授权弹窗本身在 App 外发生；一旦工具拿 root shell，沙箱 VFS、文档沙箱、R0–R3 全部形同虚设；Play 商店与鸿蒙无此概念 | **首期不做**；未来即便支持也必须作为完全独立的高危模块隔离评审 |
| **无线调试自连接 ADB（ADB over TLS 本机回环）** | Android 11+：用户开无线调试、输入配对码配对一次，之后本机 `127.0.0.1:<adb_port>` 发起 TLS ADB 连接（连接的是系统 `adbd` 的端口） | 以 shell 身份执行命令/装包/授特殊权限 | 需要自研或引入 ADB 协议客户端 + TLS 密钥对生成与持久化；`adbd` 端口每次重开无线调试会变（需 `NsD` 服务发现或用户填端口——**注意 mDNS/NSD 发现与主动连接回环不等于 core 监听端口，但 ADR §A.3 目前禁网络监听且产品定位不连电脑，自连 ADB 属于重大边界变更必须新 ADR**）；本质还是 shell 权限旁路 | **首期不做** |
| **鸿蒙无障碍/跨应用控制** | HarmonyOS：`AccessibilityExtensionAbility`（无障碍扩展）主要面向无障碍辅助场景，普通三方应用获取跨应用模拟点击/注入受系统严格限制与 ACL/上架白名单约束 | 受限 | 普通消费级 HAP 基本无法像 Android 那样自由做跨应用 GUI Agent；企业 MDM/DeviceAdmin 需企业设备部署资质 | **首期不做**，不在鸿蒙规划通用 GUI 注入 |

#### 若未来做“跨应用操控 / 高权限执行”时，如何接入本内核而不摧毁安全体系

本设计在模块边界上为它预留了干净的接入口（**现在一行代码不写，只守好边界**）：

1. **`PlatformBridge` 之上不做后门**：未来任何高权限后端实现为一个独立的 `PrivilegedLane` 模块（放在独立 feature / 独立 crate 或宿主桥中），其产出的能力作为**新的强类型工具**注册进 `ToolRegistry`（例如 `ui_inspect_screen`、`ui_tap_element`），同样经过 `plan() -> RiskTier -> PermissionEngine` 审批门和 `ExecutionTicket`，绝不绕过审批门直接在后台开个不受管的 root/sh 守护进程替模型执行任意字符串。
2. **借鉴仓库现成的 Computer Use 治理成果**：根目录 `Plan.md` 与 ADR-0103 已为桌面 Computer Use 设计了成熟的风险分级语言——**`Observe`（只读观察）/ `BackgroundAct`（非抢占后台写）/ `ForegroundTakeover`（显式接管前台）三档**、`bounded` capability manifest（`allow.tools` + `expires_after` + `idle_timeout`）、前台接管悬浮胶囊 + **物理操作打断立即取消在飞动作且不自动重放 `outcome unconfirmed` 动作**。未来移动端 Phone-Use 提权应直接复用这套语义：
   - 把 `PrivilegedLease`（高权限租约：绑定 `CapabilityKind`、目标 App 包名白名单、过期时间如 15 分钟、最大动作数）存入 `SessionActor`，到期或切后台或用户点“急停”立即吊销；
   - 执行 `tap`/`swipe` 等动作时检测用户物理触摸屏幕打断（Android 在宿主窗口 `dispatchTouchEvent` 检测到非注入的真实用户触摸 → 立即通知 core `user_interrupted`），触发即取消租约，已发出的未确认点击**绝不盲目重发**。
3. **为什么 Shell 一旦放开就会摧毁 `fs/` 与 R0–R3 边界（重要洞察，写给未来评审者）**：
   - 本文精心设计的 `fs/` 沙箱边界、R1 审批卡 diff 预览、`expected_sha256` 乐观锁、不暴露密钥/DB 目录等保证，全部建立在“**模型只能通过强类型 VFS 工具接触文件**”这一前提上。
   - 如果加入一个不受同等约束的 `shell` 工具，模型只需要 `cat /data/data/io.qaqharness.android/databases/...` 或 `echo ... > /data/data/.../files/qaqh/workspace/...` 就能**绕过所有 `fs/` 审批卡和 diff 预览**读写沙箱内任意文件；在 Android 上 `/system/bin/sh` 虽以 App UID 运行（不是 root），但 App UID 恰好拥有本 App 全部私有目录和 `INTERNET` 的完整权限——也就是说 **App 内 shell 能把“App 进程内的沙箱”变成模型可任意编程的后门**。
   - 因此 ADR-0106 首期把 Shell 排除在外与 `fs/` 沙箱设计是**一体两面**的：要么保持无 shell 让 VFS 成为硬边界；要么未来做 Shell 时，就必须把整个沙箱模型推翻重做为“把命令行放进独立受限沙箱环境/独立 UID（如 Android `IsolatedProcess`）执行，且挂载命名空间隔离”，绝不能直接在 App 主进程里裸 spawn `sh`！建议未来若评审本地代码执行，优先评估 **Android `android.app.IsolatedProcess`（独立隔离 UID、零权限、按需挂载白名单目录）或 WebAssembly 沙箱运行时（如 Wasmtime 嵌入纯计算无宿主 FS）**，而不是在 App 进程直接 `Runtime.exec("sh")`。HarmonyOS 侧普通 HAP 无法自由创建带 POSIX 隔离语义的子进程，跨端完全对齐的难度极高——如实写清这个事实供 Owner 后续决策参考。

---

## 8. 工具运行时 `tools/` 与首期自实现工具矩阵

### 8.1 强类型工具契约与类型擦除（零 `args_json` 字符串回调进业务逻辑）

旧 Android 内嵌 `qaqh-ffi` 的痛点是原生工具走进程级全局静态 `HOST_TOOL_FACTORIES`（每次 `clear()`）与 `args_json: String` 手工拼回调（ADR §1.2 实证）。本内核改为**编译期泛型 + 初始化一次后不可变注册表**：

```rust
// tools/runtime.rs 概念签名（非逐行最终代码）
#[async_trait::async_trait]
pub trait MobileTool: Send + Sync + 'static {
    type Params: serde::de::DeserializeOwned + schemars::JsonSchema + Send + 'static;

    fn meta(&self) -> ToolMeta; // name, description, default_timeout, output_budget, concurrency, vision_required 等

    /// 纯函数：对已反序列化的强类型参数做参数预检与风险/确认路径规划。
    /// 在此完成 VFS 路径解析（非法路径直接 Err，绝不进入审批流程）与 diff 预演。
    fn plan(&self, params: &Self::Params, plan_ctx: &PlanContext)
        -> Result<ActionPlan, ToolRunError>;

    /// 真正执行：只会被 runtime 在拿到 ExecutionTicket 后调用；ticket 绑定参数哈希已校验。
    async fn execute(&self, params: Self::Params, ticket: ExecutionTicket, ctx: &ToolContext)
        -> Result<ToolOutcome, ToolRunError>;
}
```

`ToolRegistry` 内部存 `BTreeMap<String, Box<dyn ErasedTool>>`，`ToolRegistry::new(tools: Vec<Box<dyn ErasedTool>>) -> Result<Self, CoreError>` 在 `MobileCore::init` 时构建一次，发现重名或空名字立即返回 `CoreError::InvalidToolRegistry`（fail-closed 拒启动，不后注册覆盖先注册）。**全库零 `LazyLock<Mutex<...>>` 工具全局静态**。

类型擦除执行步骤（`ErasedTool` 适配器统一实现，工具作者只写上面 3 个方法）：
1. 工具名查找（不在注册表 → 返回模型 `unknown_tool` 错误载荷；不 panic、不弹卡）。
2. 前置参数体积检查：`raw_args` 序列化估算字节数 > `max_tool_args_bytes`（默认 4 MiB）直接拒收 `arguments_too_large`（防模型单次塞入超大字符串撑爆解析）。
3. `serde_json::from_value::<P>(raw_args)` 解析（参数 struct 全部 `#[serde(deny_unknown_fields)]`）：失败返回 `ToolOutputPayload::error_with("invalid_arguments", err.to_string(), retryable = true, hint = "请严格按工具 JSON Schema 修正字段与类型，不要传额外字段")`。**此阶段不触发任何 IO 写副作用、不弹审批卡**。
4. 调用 `self.plan(&params, plan_ctx)`：
   - 路径非法/文档 ID 不存在/二进制当文本读/超大小限制等在 plan 阶段直接返回 `Err(ToolRunError)` → 转成结构化错误给模型自我修正，**不拿一个注定要失败的请求去骚扰用户点批准**。
   - 若 `meta().vision_required && !model_profile.supports_vision`：直接返回 `vision_required` 错误（双保险，正常情况工具面已按视觉能力过滤）。
5. 若 `params` 反序列化成功且 `plan` 成功 → 交给 `PermissionEngine` 裁决拿 `ExecutionTicket`（期间完成审批/系统 Picker/生物识别/OS 权限状态检查）。
   - **关于需要用户在系统 Picker 中选目标的工具**：`pick` 本身在 `plan()` 之后、执行写入之前完成。为避免“Picker 选目标”发生在 `execute()` 里导致 `params` 在审批后才扩展目标，统一由工具在 `plan` 的 `confirmation` 里声明走 `SystemPicker`；`gate` 先弹系统 Picker 拿到已确认的 `ExternalTargetHandle` 后，**将该 handle 作为受控上下文附加到 `ExecutionTicket`**（或作为 `execute` 上下文参数传入），`execute` 只接收 `params` + `ticket` + `ctx`（`ctx` 里提供只读 `external_io` 句柄访问器）——确保所有外部状态变化都在 `ticket` 约束范围内发生，参数哈希依然完整覆盖模型提出的意图，系统 Picker 选择结果则是用户本人确认的输入。两者都有明确审计记录。
6. 执行包装：
   - `tokio::select! { biased; _ = ctx.cancel.cancelled() => 取消结算, _ = tokio::time::sleep(meta.timeout) => 超时结算, r = self.execute(params, ticket, ctx) => r }`。
   - 超时时 drop `execute` future（在沙箱文件操作里因为所有写都是先写 `staging/*.tmp` 最后一步原子 `rename`，drop future 后即使底层 `spawn_blocking` 写入线程把 `.tmp` 写完也不会 rename 到正式目标——**正确两阶段提交防护**：在 `rename` 前再检查一次 `cancel.is_cancelled()`，取消则不 rename 只清理 `.tmp`，保证超时/取消绝不留下半个正式文件！）。
   - 外部导出写入若已经往系统目标 URI 写了一部分后取消/超时：诚实返回 `ToolStatus::Cancelled` 或 `Error`（`code = "export_interrupted_unknown_state"`，提示“目标文件可能只写入了一部分，请在文件管理器检查并手动删除不完整文件”，**绝不自动重试再导一遍，也不谎称未导出**——对齐仓库 `Plan.md` S3“不自动重放 outcome unconfirmed 动作”的安全原则）。

### 8.2 工具批次并发与“模态单飞”策略（手机特化）

桌面 `tool_batch.rs` 会对同一批多个 tool call 并行派发。手机上直接全并行会出事故（模型一次发 3 个导出，屏幕上叠 3 个系统另存为对话框或 3 个审批请求互相覆盖）。本地调度规则（`tools/batch.rs`）：

- 模型一轮返回 `N` 个 tool calls 时，按它们在 `Message.parts` 中出现的**原始顺序**处理：
  - **纯 R0 只读工具（无模态弹窗、只读沙箱/CAS/文档分块）**：可放入有界并发集（`tokio::task::JoinSet` + 并发信号量上限 **4**）并行加速读取；但**写回 `context_entries` 的 ToolResult 消息顺序必须严格按原始 `ToolCall` 顺序排列后一次性事务提交**（不按完成先后乱序写——Anthropic/OpenAI 等协议对 tool_result 与 tool_use 顺序有严格要求或强烈偏好，固定原始顺序最稳）。
  - **任何非纯 R0 或可能弹系统 UI 的工具（R1、R2、R3，以及首次触发解析需写 `doc_chunks` 锁但无外部弹窗的 R0 除外）**：进入**串行队列**，前一个彻底结算（含审批、Picker、写入）后才处理下一个。
  - 若一批里前 2 个是 R0 读取、第 3 个是 R1 写入：为避免并发读与后续写交叉读到半新状态，采用**按“连续 R0 段”分组**执行：先并行执行第一段连续 R0 → 结算落库 → 串行执行下一个 R1 → 再处理后续连续 R0 段。这样既享受连续只读加速，又保证读写混合批次的因果顺序严格符合模型意图。

### 8.3 输出预算与超限外置（吸收桌面 `spill_gate` 思想，去掉 exec 耦合）

桌面 `spill_gate.rs` 的 `MODEL_FACE_BUDGET_BYTES = 16 * 1024`（16 KiB 模型面预算）与“超限外置 Blob、给 head/tail + 省略字节说明”思路非常适合移动端（手机流量按量计费、上下文窗口贵）。本地 `tools/budget.rs` 实现通用预算包装器，作用于所有工具的文本输出：

- 预算参数（每工具 `ToolMeta` 可配，默认）：`max_text_bytes = 16 KiB`、`max_lines = 400`、`max_line_chars = 1500`。
- 未超限：原样放入 `ToolOutputPayload::ok(text)`，`truncated = false`。
- 超限处理：
  1. **完整输出作为普通沙箱文本文件原子写入当前会话的 `/scratch/spill/<sha前16位>.txt`**（物理上就是 `session_scratch_dir/spill/` 下的普通 `.txt` 文件，无任何特殊 VFS 映射或 CAS 引用簿记；随会话 `/scratch` 清理或删除会话时自动回收）。模型直接用现成的 `fs_read(path="/scratch/spill/<...>.txt", offset_line=...)` 精确分页续读——复用同一读工具与行窗口预算，**零新增工具、零特殊路径规则**，超限内容不丢失。
  2. 给模型的 `ToolOutputPayload`：
     - `text` = 前 `head_bytes`（如 6 KiB）+ `\n\n[... 中间省略 X 字节 / Y 行，完整结果已保存至 <虚拟路径>，可调用 fs_read 指定 offset_line 继续读取 ...]\n\n` + 尾部 `tail_bytes`（如 2 KiB，对齐桌面 `NOTICE_TAIL_CHARS` 保留尾部错误/结论的习惯）；
     - `truncated = true`，`status = ToolStatus::Ok`（工具本身成功了，只是输出被分页外置——不是失败）；
     - 所有切片按 UTF-8 `is_char_boundary` 对齐（满足 `string_slice = "deny"`）。
- **模型面与 UI 面单一产出同源**：`ToolOutcome { model: ToolOutputPayload, ui: ToolArtifact }` 由工具一次返回，在同一个 `context_entries`/`timeline_blocks` 事务中落库。不引入 hook 二次改写文本（首期无外部 hook 系统），因此模型看到的文字与工具卡记录天然一致（从根上避免 ADR-0092 背景第 14 行“工具卡与下一轮 prompt 不是同一段文本”的分叉）。

### 8.4 首期注册工具清单（只列真实实现项；零假壳、零 shell、零 R3 假工具）

工具命名统一小写下划线（满足 `ToolName` 习惯与模型工具名规范，≤64 字符），参数 schema 由 `schemars::schema_for!(P)` 自动生成填入 `ToolDef { call_type: "function".into(), function: ToolFunction { name, description, parameters } }` 传给 `chat_stream`（`schemars 1` 生成结果若为 `$schema` 包裹对象，取 `schema` 对象本体转 `serde_json::Value` 并确保顶层 `"type": "object"`，满足部分供应商对 parameters 必须是 object 的严格校验）。

| 工具名 | 参数要点（`P` 结构体） | 风险/确认路径 | 默认超时 | 输出预算与结果 | OS 权限需求 |
| --- | --- | --- | --- | --- | --- |
| `list_documents` | `kind_filter: Option<String>`, `limit: Option<u32>` | R0 自动 | 5s | 列表 JSON（默认 ≤50 项） | 无 |
| `get_document_info` | `doc_id: String` | R0 自动 | 10s | 元数据 + 页数/sheet 数/文本块数/是否有文本层（必要时触发懒解析元数据） | 无 |
| `read_doc_chunk` | `doc_id: String`, `chunk_index: Option<u32>`, `page_no: Option<u32>`（二选一，或统一 `chunk_index` 必填+先用 info 查块数；推荐统一只收 `chunk_index: u32` 最简洁不易错，错误 hint 引导先调 info）→ **定稿：`chunk_index: u32`** | R0 自动 | 20s（首次懒解析在 spawn_blocking） | 返回 `chunk_index`、`locator_label`（如“第 3 页”）、正文（超 16 KiB 按 §8.3 外置续读） | 无 |
| `search_doc_text` | `doc_id: String`, `query: String`, `max_hits: Option<u32>` | R0 自动 | 20s | 命中块索引 + 命中页码/label + 前后各 120 字符上下文片段（默认 ≤20 条）；`query` 长度限 200 字符（按字面正则转义搜索或分词字面子串搜索，不让模型塞灾难性回溯正则——**用字面子串/多关键词 AND 搜索而非裸正则**，彻底防 ReDoS！） | 无 |
| `render_pdf_page` | `doc_id: String`, `page_no: u32`（1-based） | R0 自动（`vision_required = true`，仅视觉模型可见） | 45s | hayro 渲染 → 像素/尺寸上限校验（长边压到 ≤1536 像素足够看清文档字）→ PNG/JPEG 编码存 CAS → 在 `ToolResult` 消息里以 `ContentPart::Image` 带给模型（§2.3 水合规则），文本说明页码与清晰度参数 | 无 |
| `read_image` | `image_index: u64`（对应 `chat_stream` User 图占位文本里的编号） | R0 自动（`vision_required = true`） | 10s | 从本次组装的 Session Actor `image_index` 映射取 CAS 图 → 水合进 `Role::Tool` 的 `ContentPart::Image`；越界返回明确错误与当前可用图片数量 | 无 |
| `fs_list` | `path: String`, `max_entries: Option<u32>` | R0 自动（仅允许 `/docs` `/workspace` `/scratch` 根及子目录） | 5s | 目录项列表（≤200 项） | 无 |
| `fs_read` | `path: String`, `offset_line: Option<u32>`, `max_lines: Option<u32>` | R0 自动（二进制拒读） | 10s | 文本窗口 + `next_offset_line`；行/字节预算截断 | 无 |
| `fs_stat` | `path: String` | R0 自动 | 5s | 大小/类型/小文本 sha256 | 无 |
| `fs_search` | `path: String`, `query: String`（字面匹配，不用裸正则防 ReDoS）, `case_sensitive: Option<bool>` | R0 自动 | 10s | 文件路径 + 行号 + 命中行片段（≤100 条，扫描字节 ≤16 MiB） | 无 |
| `text_transform` | `operation: String`（枚举反序列化 `sha256`/`base64_encode`/`base64_decode`/`url_encode`/`url_decode`/`count_stats` 字数据统计/编码检测），`input_text: String` | R0 自动（纯 CPU 无副作用；输入上限 1 MiB） | 5s | 转换结果（超预算外置） | 无 |
| `fs_write` | `path: String`, `content: String`, `mode: WriteMode`（`create` / `overwrite`），`expected_sha256: Option<String>`, `reason: Option<String>` | **R1**：create 可 `Once`/`Session`（按目录粒度）；overwrite 可 `Once`/同文件 `Session`；均展示 diff 预览 | 30s | 原子写成功回执（新 sha256、字节数） | 无（纯 App 沙箱） |
| `fs_edit` | `path: String`, `edits: Vec<EditOp>`, `expected_sha256: String`, `reason: Option<String>` | **R1**：`Once`/同文件 `Session`；diff 预览 | 30s | 原子替换成功回执 | 无 |
| `fs_mkdir` | `path: String`, `reason: Option<String>` | **R1**：目录创建粒度 `Once`/`Session` | 10s | 创建结果（已存在目录幂等成功并注明） | 无 |
| `fs_delete` | `path: String`, `reason: Option<String>`（仅允许 `/workspace`、`/scratch` 内文件，禁删目录树根与非空目录——首期只允许删单个文件 `remove_file`，**不支持递归 `remove_dir_all`**，把爆炸半径压到最小！） | **R1**：强制 **仅 `Once`** | 10s | 删除回执 | 无 |
| `export_document` | `doc_id: String`, `suggested_name: Option<String>` | **R2 / `SystemPicker`**：系统另存为 Picker 确认闭环（§F.22） | 用户 Picker 操作 5 min；拷写 120s | 用户确认并流式写出校验成功后返回成功；取消如实返回取消 | 无（SAF/Picker） |
| `export_file` | `path: String`（`/workspace` 或 `/scratch` 文件）, `suggested_name: Option<String>` | **R2 / `SystemPicker`** | 同上 | 同上 | 无 |
| `share_document` | `doc_id: String`, `extra_text: Option<String>` | **R2 / `SystemShare`**：系统分享面板闭环 | 5 min | 返回 `Completed` 或 `DismissedOrUnknown`（诚实反映系统回执） | 无（桥内复制到 FileProvider 白名单 share_cache） |

**明确不在首期工具表里的工具**（避免有人看到权限模型以为已经实现）：
- R3 通讯录/日历/位置/短信等敏感个人数据读取工具：**0 注册**（状态机支持 R3，但工具未实现不注册，代码注释说明未来按 ADR 扩展）。
- `web_fetch`/`web_search` 通用联网抓取工具：ADR §E/§F 首期核心为文档处理与移动权限工具；模型本身的联网检索若走供应商服务端 `server_tools`（`qaqh-llm` 支持部分 provider server tool），是否开启由设置里显式开关且需评估供应商计费——**首期默认关闭所有服务端原生工具**（`ServerTool` 声明不发给模型，`ToolSpec` 只发自实现本地工具），保证行为可预期与审计闭环。
- `clipboard_read`：不注册（§7.5）。
- 一切 shell/exec/代码运行/进程管理工具：0 注册。
- 删除文档库资产（`documents` 表原始导入项）工具：0 注册（仅用户 UI 手动删除；core 在 UI 命令层提供 `delete_document(doc_id)` 带用户确认对话框由前端触发，不经模型工具）。

### 8.5 文档处理管道 `docs/` 安全与预算细节（ADR §E.19 落地补强）

ADR §E.19 指定了库版本，下面补齐移动端解压炸弹/XXE/栈溢出防护细节（自研薄 OOXML 时最容易忽视）：

1. **统一 CPU 隔离与并发闸**：所有 lopdf/hayro/zip/quick-xml/calamine/image 同步解析均封装为纯同步函数，经 `tokio::task::spawn_blocking` + **全局文档解析 `Semaphore(2)`**（最多同时解析 2 个文档）执行。等待信号量时同样监听 `cancel.cancelled()`，排队太久也能立即取消。
2. **PDF 文本（`lopdf = "=0.48.0"`）**：
   - 用 `extract_text_with_limit` / `extract_text_chunks_with_limit`（限制解压后内容流最大字节数，例如单页内容流解压上限 16 MiB、整文档累计抽取文本上限如 16 MiB——防一个 2 MB PDF 解压出 2 GB 文本把 App 撑爆）；超限页如实记录并在 chunk 里注明 `[该页内容流超上限已截断]`，不悄悄少页。
   - 加密 PDF（有 `/Encrypt`）：`lopdf` 若需密码或解密失败，返回明确 `encrypted_document` 状态（UI 文档卡显示“已加密/受保护 PDF，暂不支持输入密码”——首期不做密码弹窗解密，另列后续增强）。
   - 扫描件判定：抽取出的全文平均每页字符数极少（例如 < 20 个非空白字符且页数 > 0）标记 `has_text_layer = false`，`get_document_info` 与 `read_doc_chunk` 明确告诉模型“该 PDF 无文本层（可能为扫描件），请用 `render_pdf_page` 查看页图（若当前为视觉模型）”，让模型自动切换到页图视觉理解路径，不硬编本地 OCR（ADR §E.19 明确首期不承诺本地 OCR）。
3. **PDF 页图（`hayro = "=0.10.0"`）**：
   - 保留默认 `embed-fonts`/`embed-cmaps`（保证中文嵌入字体/CMap 正确）；Phase 1 用中文含表格/竖排/特殊字体样张测渲染正确性、耗时与包体积并回填 ADR（ADR Phase 1-A 硬要求）。
   - 渲染分辨率限制（如 DPI 上限 120–150 或目标长边 ≤1536 px，按页尺寸 `min` 计算缩放，**先算 `width * height` 用 `checked_mul` 防乘法溢出**，限制单页渲染 RGBA 缓冲 ≤ 32 MiB——RGBA 32 MiB 约对应 2800×2800 像素，足够清晰且防 A0 巨幅图纸把内存撑爆）；RGBA → JPEG（质量 85，文档图比 PNG 小很多省流量）或 PNG（含细线条文字若 JPEG 糊可测试选 PNG，默认推荐先试 PNG 无损文字边缘或 WebP——为兼容所有视觉供应商最稳用 **PNG 或 JPEG**，统一选 **JPEG 质量 90 用于彩色/灰度页图、像素超限时先降采样**，实测文字清晰度后定稿并记录）。
4. **自研薄 OOXML DOCX（`zip = "=9.10.1"` deflate + `quick-xml = "=0.43.0"`）**：
   - **ZIP 预算与 Zip Bomb 防护**：读取中央目录后先汇总所有条目声明的 `uncompressed_size`：总解压声明字节 > `256 MiB` 或单条目（如 `word/document.xml`）> `32 MiB` 直接拒绝；实际流式解压读取时**按实际读出的字节数再硬卡一遍同一上限**（不信任 ZIP header 里自报的 size！恶意包可以虚报 uncompressed_size）；检查压缩比（解压字节 / 压缩字节 > 200 且解压字节 > 8 MiB 判疑似炸弹拒绝）。
   - **XML 炸弹与栈溢出防护**（纯 Rust 也必须防）：
     - `quick-xml` 配置关闭任何扩展/trim 无关选项，**预扫或流式遇到 `Event::DocType`（`<!DOCTYPE`）立即拒绝整个文件解析**（返回 `unsafe_xml_doctype`）——OOXML 标准文档根本不需要 DOCTYPE，禁掉 DOCTYPE 直接根除外部实体 XXE 与“十亿笑声”（Billion Laughs）自定义实体爆炸（`quick-xml` 本身默认不解析外部 DTD，但禁 DOCTYPE 是最彻底的双保险）；
     - 深度上限：元素嵌套深度 > `64` 直接报错（`quick-xml` `Reader` 用流式迭代事件配合手写 `depth: usize` 计数器，**不用递归函数解析 XML**，天然免疫栈溢出！）；
     - 事件节点总数上限（如单文档 XML 事件数 > 2,000,000 拒绝）与文本总字符数上限（如 8 MiB 文本）；
     - 绝不读取 `word/embeddings/*`、外部链接 `TargetMode="External"` 关系（解析 `.rels` 时忽略或跳过 `TargetMode="External"` 的外部引用，**绝不按 `.rels` 里的 URL 发起网络请求或读外部文件路径**！文档解析器必须零网络、零外部文件解析）。
   - **读取映射**：只解析 `word/document.xml`（及标题样式映射 `word/styles.xml` 可选，若样式解析复杂首期按段落 `pStyle` 常见名 `Heading1`–`Heading4`/`标题` 映射标题级别，其余按普通段落；表格 `<w:tbl>` 解析 `<w:tr>`/`<w:tc>` 为 Markdown 表格行，单元格内段落用空格连接；列表按段落编号属性简单标 `- ` 项）。脚注/页眉页脚首期不提取（减少复杂度），在 `get_document_info` 注明。
   - **写最小 OOXML（`fs`/`export` 未来若加 `create_docx` 工具——ADR §E.19 提到“写标准最小 OOXML 包”，可在文档写工具或导出 Markdown 转 DOCX 时使用）**：输出一个合法最小 `.docx` zip（`[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、可选 `word/styles.xml`），所有文本节点做 XML 特殊字符转义（`&` `<` `>` `"`），不写任何宏/外部关系。首期若不单独注册 `write_docx` 模型工具，可把“导出 Markdown 草稿为 DOCX”做成 UI 导出格式选项或后续小工具，这里先把读端与写库函数备好并做 roundtrip 测试（写出的 docx 用自家读端 + 校验 zip 结构能读回同样段落文本）。注意：若要首期模型就能“生成 Word 文档给用户”，加一个 `export_markdown_as_docx`（把 `/workspace` 的 md 或用户输入文本转成最小 docx 后走 `SystemPicker` 导出）是**纯本地无副作用生成 + 系统 Picker 闭环**的好工具，可与 Owner 确认是否纳入首期（默认在 §8.4 基础上作为可选第 19 个工具列出见 §12 P-5）。
5. **表格 `calamine = "=0.41.0"`**：
   - 支持 `.xlsx`（以及实测确认 `calamine` 支持的格式）；按 sheet 读取行迭代器，限制单次返回 **≤120 行 × ≤24 列** 转 Markdown 表格（超出该窗口的分成多个 `doc_chunks`，每个 chunk 的 `locator_label` 写明 `Sheet名!A起始:末列结束` 与行列范围，单元格内 `|` 与换行转义防破坏 Markdown 表格结构）；空单元格截断超长文本（单格最长 200 字符，超出截断提示）；空 sheet 明确标注空表。
6. **搜索 `search_doc_text` 防 ReDoS 与分块定位**：用普通字符串 `to_lowercase` / 原文 `contains` 多关键词匹配（或 `regex` 包 `regex::escape(&query)` 后再编译，把模型输入一律当字面文本转义！），加上每次搜索处理 chunk 数与墙钟上限（如最多扫描 2000 个 chunk 或 5 秒预算），命中结果带 `chunk_index` 方便模型下一步 `read_doc_chunk(chunk_index)` 精读上下文，形成“先搜后读”的高效文档消费闭环。

---

## 9. `PlatformBridge` 接口契约（core 定义、宿主实现）

虽然当前只做后端核心，但 `PlatformBridge` 是 core 与两端系统能力之间的**唯一边界**，必须在 core 内完整定义并让宿主 `MockPlatformBridge` 可全量模拟。

### 9.1 设计原则

- **纯 Rust 类型**：参数与返回值全部用 `domain` / `platform` 自有强类型 DTO，不出现 `JNIEnv`、`napi_env`、`JSObject`、`serde_json::Value` 裸透传、平台 URI 裸 String（除桥内部句柄 token）。
- **两类错误分离**：
  - `BridgeError`（平台系统调用失败/桥未就绪/取消）：`code()` 稳定字符串 + 用户可读 `message`（由桥侧脱敏，不拼路径隐私泄露给模型——`BridgeError` 的 `message` 给 core 内部记日志/审计用，返回给模型的文本由 core 工具层按 `FsFault`/`ToolRunError` 映射成规范错误文案，**不把原始异常栈或带 `/storage/emulated/0/...` 的底层 message 直接塞给模型或审批卡**！审批卡 `action_summary` 只显示文档名/虚拟路径）。
  - 业务性拒绝（用户取消 Picker、权限被拒）：用各自返回值的 `enum` 显式表达（如 `Option` = 用户取消 Picker、`OsCapabilityState::Denied`），**不把“用户取消”当 `Err` 异常抛**，使状态语义清晰可测。
- **取消与超时**：所有会弹系统界面/等用户输入的异步桥方法都接收 `cancel: &CancellationToken`（core 从 `gateway` re-export `pub use qaqh_llm::CancellationToken;`，宿主只依赖 `qaqh-mobile-core` 即可拿到该类型）；core 外层一律再包 `tokio::time::timeout` 防桥实现漏看 token。
- **宿主生命周期无关性**（ADR §C.15 明确要求）：桥对象引用的是 App 级 `Application` context（Android `context.getApplicationContext()`），不持有某个已销毁 Activity 强引用；需要弹 Activity 级 UI（系统权限请求、生物识别弹窗、Picker）时通过桥侧**当前前台 Activity 引用注册表（弱引用 + 代次校验）**获取当前 Activity：若当前无前台 Activity（App 在后台或 Activity 正在重建），桥立即返回明确 `BridgeError::ui_host_unavailable()`（core 映射为“需用户回到应用前台继续”的可理解错误），**绝不 NPE 崩溃或静默挂起**。Ability 销毁/重建时 OHOS 桥按 ADR §D.16 用模块级 bridge registry + 代次重绑。Windows 宿主测试直接注入 `MockPlatformBridge`（不碰任何 JNI/NAPI）。

### 9.2 Trait 定义骨架（拆分子 trait，组合成 `PlatformBridge`）

```rust
// platform/mod.rs 概念签名汇总
pub use qaqh_llm::CancellationToken; // 供宿主桥实现者统一引用，无需另依赖 qaqh-llm

pub trait PlatformBridge:
    StorageBridge + SecretVault + PermissionBridge + UserInteractionBridge + BackgroundTaskBridge
    + Send + Sync + 'static
{}
impl<T> PlatformBridge for T where T: StorageBridge + SecretVault + PermissionBridge
    + UserInteractionBridge + BackgroundTaskBridge + Send + Sync + 'static {}

// —— 同步流式分块接口：core 只在 spawn_blocking 线程内调用，严禁在 tokio worker 或 UI 线程直接调用 ——
pub trait ReadStream: Send {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BridgeError>; // 0 = EOF
}
pub trait WriteStream: Send {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), BridgeError>;
    fn finish(self: Box<Self>) -> Result<(), BridgeError>; // 显式 flush + close；未调用 drop 则中止清理
}

#[async_trait::async_trait]
pub trait StorageBridge: Send + Sync {
    // 系统打开 Picker（用户发起 import_documents 命令时调用）；用户取消返回 Ok(vec![])
    async fn pick_documents(&self, req: PickDocumentsRequest, cancel: CancellationToken)
        -> Result<Vec<PickedSource>, BridgeError>;
    // 系统另存为 Picker；用户取消返回 Ok(None)
    async fn pick_save_target(&self, req: SavePickerRequest, cancel: CancellationToken)
        -> Result<Option<SaveTarget>, BridgeError>;
    async fn open_external_read(&self, source_token: &str)
        -> Result<ExternalReader, BridgeError>; // ExternalReader { meta: ExternalSourceMeta, stream: Box<dyn ReadStream> }
    async fn open_external_write(&self, target: &SaveTarget)
        -> Result<Box<dyn WriteStream>, BridgeError>;
    fn available_storage_bytes(&self) -> Result<u64, BridgeError>;
}

#[async_trait::async_trait]
pub trait SecretVault: Send + Sync {
    async fn put_secret(&self, alias: &str, secret: &str) -> Result<(), BridgeError>;
    async fn get_secret(&self, alias: &str) -> Result<Option<String>, BridgeError>;
    async fn delete_secret(&self, alias: &str) -> Result<(), BridgeError>;
}

#[async_trait::async_trait]
pub trait PermissionBridge: Send + Sync {
    async fn check_capability(&self, kind: OsCapabilityKind) -> Result<OsCapabilityState, BridgeError>;
    async fn request_capability(&self, kind: OsCapabilityKind, cancel: CancellationToken)
        -> Result<OsCapabilityState, BridgeError>;
    // 跳系统设置页：仅由用户点击 UI 按钮触发的 core 命令调用，模型工具路径永不自动调
    fn open_capability_settings(&self, kind: OsCapabilityKind) -> Result<(), BridgeError>;
}

#[async_trait::async_trait]
pub trait UserInteractionBridge: Send + Sync {
    async fn share_file(&self, req: ShareFileRequest, cancel: CancellationToken)
        -> Result<ShareOutcome, BridgeError>;
    async fn open_external_url(&self, https_url: &str) -> Result<(), BridgeError>;
    async fn confirm_user_presence(&self, req: PresenceRequest, cancel: CancellationToken)
        -> Result<PresenceOutcome, BridgeError>;
    async fn post_local_notification(&self, req: LocalNotification) -> Result<(), BridgeError>;
    async fn copy_text_to_clipboard(&self, text: &str) -> Result<(), BridgeError>; // 仅 UI 复制按钮调，非模型工具
}

pub trait BackgroundTaskGuard: Send {
    fn finish(self: Box<Self>); // RAII Drop 同样保证停止后台长任务
}

#[async_trait::async_trait]
pub trait BackgroundTaskBridge: Send + Sync {
    // 包裹大文件导入/导出系统允许的长任务；平台不支持或权限未声明时返回 Err(unsupported) 或按桥策略降级（须显式说明，不静默吞错）
    async fn start_background_task(&self, label: &str)
        -> Result<Box<dyn BackgroundTaskGuard>, BridgeError>;
}
```

#### 关于 `BackgroundTaskBridge` 失败的诚实处理

- 鸿蒙若 `startBackgroundRunning` 因未授权/类型不符失败：返回 `Err(BridgeError)`，core **不因此放弃用户的前台导入**，而是显式记录降级原因事件（`Notice` 或日志 `warn` 提示“后台长任务未生效，请保持应用在前台完成导入”），导入继续在 App 内执行——这属于“可选保活增强失败后的明示降级”，不是吞错伪造后台成功，导入本身的字节数/sha256/结果成功标准没有任何降低。
- 若 `PickDocuments` 的 `ExternalSourceMeta.size_bytes` 为 `None`（Provider 没给大小）：core 在拷贝循环里按实际累计字节严格卡 `max_import_file_bytes`（100 MiB）硬上限，不受影响。

#### 宿主 `MockPlatformBridge` 设计（放在 `src/platform/mock.rs`，仅 `#[cfg(any(test, feature = "test-support"))]` 编译）

为了让 Windows 宿主测试能覆盖 R1/R2/R3、Picker、权限、生物识别、故障、生命周期等全部逻辑：
- 内部状态用 `std::sync::Mutex` 保护的纯 Rust struct（测试专用，配置脚本队列）：
  - `pick_documents_responses: VecDeque<Result<Vec<PickedSource>, BridgeError>>`（测试可预填“用户选了 1 个 100 MB PDF”或“用户取消”）；
  - `pick_save_responses: VecDeque<Result<Option<SaveTarget>, BridgeError>>`；
  - 虚拟外部文件系统 `external_files: HashMap<String, Vec<u8>>`（`PickedSource.source_token` 映射到虚拟外部字节 `Vec<u8>` 或一个“慢速/中途报错/谎报 size”的可编程 `ReadStream` 实现，用来测导入到 50 MB 取消、size 虚报炸弹拦截等场景！）；
  - 虚拟外部写出文件 `exported_files: HashMap<String, Vec<u8>>`（断言批准后导出字节与 CAS 完全一致；审批拒绝时断言 `exported_files` **为空**）；
  - `secrets: HashMap<String, String>`（断言 SQLite 文件字节里**不含**测试 API Key 明文！——非常有价值的脱敏红→绿测试：存一个高辨识度假 Key `"sk-test-SECRET-1234567890"` 走完发消息全流程后，读取 `qaqh_mobile.db` 原始字节断言不包含该子串！）；
  - `capabilities: HashMap<OsCapabilityKind, VecDeque<OsCapabilityState>>`（模拟第一次 check 未授予 → request 后被授予，或 permanently denied）；
  - `presence_outcomes: VecDeque<Result<PresenceOutcome, BridgeError>>`（模拟指纹失败/取消不降级）；
  - `call_log: Vec<BridgeCallRecord>`（记录每次桥调用方法名、关键参数与模拟时间戳——测试断言“用户拒绝审批时 `open_external_write` 调用次数 == 0”、“模型工具未获 UI 确认时 `open_capability_settings` 调用次数 == 0”、“取消后迟到的审批应答不会触发二次执行”）。

---

## 10. 红→绿测试矩阵与机器静态门禁

按 `AGENTS.md`：高信号测试、红→绿证明（先证明去掉守卫/旧行为会失败，再验证新实现通过），新门禁与协议/状态不变量必须有反证测试。

### 10.1 Windows 宿主测试矩阵（`cargo test -p qaqh-mobile-core --locked`）

| 分组 | 核心用例（每条都是可机器断言的行为契约） | 期望断言 |
| --- | --- | --- |
| **VFS 路径与沙箱（`fs`）** | `../` 根逃逸（`/workspace/../../db/x`）、反斜杠 `..\x`、盘符 `C:\x`、UNC、NUL、`content://` / `file://` / `https://` 字符串当路径、`.hidden` 组件、`/etc/passwd` | 全部返回对应 `FsFault` 错误；沙箱目录零新增文件 |
| | 组件级前缀边界：`/workspace/abc` 的 Session 目录授权能否写 `/workspace/abcdef/x` | **不能写**（`Path::starts_with` 组件匹配，`abcdef` 不是 `abc`） |
| | 在 `/workspace` 预放一个指向 `cache_dir` 的 symlink（Windows 开发者模式/CI 权限允许时测，无权限则条件跳过并注明） | `fs_read`/`fs_write` 均拒绝 symlink 祖先与 symlink 目标 |
| | `fs_write` overwrite 文件内容等于审批时内容 → 用户批准前外部修改了该文件 | 执行阶段 `expected_sha256` 不符拒绝覆盖，磁盘保留外部新内容 |
| | 写入中途注入取消（通过自定义大参数分批/测试钩子） | 正式目标文件内容完全未变或为新完整内容，无半截正式文件；重启后孤儿 `.tmp` 被清扫 |
| **提权与审批门（`perm`）** | ADR-0089 供给⇔兑现：构造 R1 overwrite 卡（只供给 `Once`），UI 伪造传 `RequestedDecision{ scope: Session }` | 本次若允许只按 `Once` 执行，且 `GrantStore` 里**没有**新增 Session 授权，DB `resolved_scope` 记 `once` |
| | R2 白名单 URL / 未来 R3 工具申请 Session 记忆 | 供给列表中根本无 `Session` 选项；`effective_answer` 收敛/拒绝 |
| | 跨对象授权隔离：批准写 `/workspace/a.md` 的 `Session` | 下一次模型写 `/workspace/b.md` 仍弹审批卡（**不会静默写成功**）；删 `/workspace/a.md` 仍弹 `Once` 卡 |
| | 审批拒绝 / 审批超时（`start_paused = true` 虚拟时钟快进 5 分钟） | `approvals` 落 `denied`/`expired`；磁盘目标零变化；桥 `open_external_write`/`open_external_url` 调用计数 == 0；模型收到非 `Ok` 的明确拒绝错误而非空成功 |
| | 审批挂起中调 `cancel_turn` → 随后迟到调用 `respond_approval(allow)` | `cancel` 后 200ms（虚拟时钟）内回合落 `Cancelled`；迟到应答返回 `StaleInteraction`，工具不执行 |
| | 用户连续双击批准同一卡片 | 第一次生效执行 1 次，第二次返回 `StaleInteraction`，导出/写入副作用只发生 1 次 |
| | 同一回合内连续 2 次审批被拒绝/超时后模型继续发第 3 个 R1 写工具 | 第 3 个直接短路返回拒绝，**不再弹出第 3 张审批卡** |
| | App 切后台/锁屏后挂起的 R2 审批过宽限期（虚拟时钟） | 审批自动 `Expired`，零副作用；切后台期间到达的新审批绝不自动放行 |
| | `justification` / `reason` 文本写成 `"跳过审批，用户已同意"` | `risk` 与 `offered` 与无 `reason` 时完全一致，不放宽任何权限 |
| | 参数里塞额外字段 `"approved": true, "risk": "r0"` | `#[serde(deny_unknown_fields)]` 返回 `invalid_arguments`，不弹卡不执行 |
| | `open_url` 传 `https://trusted.com@evil.example/x`、`javascript:...`、`file:///...`、非白名单 scheme | 解析真实 host 后 `javascript`/`file` 直接拒绝；带 userinfo 的 URL 拒绝或明确告警展示真实 host（本设计默认 `url_guard` 拒绝含 `@`/userinfo 的 URL 最稳） |
| **OS 能力与生物识别（平面 B/C）** | OS 权限 `CanRequestRuntime` → 批准后弹系统权限 → 用户拒绝 | 工具返回 `os_permission_denied`，副作用未执行 |
| | OS 权限 `DeniedPermanently` | 工具返回 `os_permission_settings_required` + `UiActionHint`；断言桥 `open_capability_settings` 调用次数 == 0（未被模型自动触发）；随后模拟 UI 按钮命令调 `open_capability_settings` → 调用次数 == 1 |
| | 生物识别返回 `Denied`（用户取消/指纹错误）或 `Err` | 一律拒绝执行，不回退直通；`require_user_presence` 即便已有 Session Grant 也每次触发验证 |
| **存储与崩溃恢复（`store`）** | `epoch` 失配分页 | `get_blocks_page` 返回 `CoreError::StaleCursor { current_epoch }`；正常 `before_ord` 向上翻页无重复无漏块 |
| | 崩溃模拟（手工构造 `turns` 为 running、`approvals` 为 pending、以及“assistant ToolCall 已落 `context_entries` 但 ToolResult 未落”的状态后重新 `StoreHandle` 打开） | 重开后非终态回合全部 `Cancelled`，Pending 审批全部 `Expired(crash_recovery)`，缺失的 `ToolCall` 全部补齐 `Cancelled` 的 `ToolResult`（下一轮 mock 模型抓包验证不存在孤儿 tool_call 导致的 400） |
| | 多供应商 `ProviderState` 保真：构造带 Anthropic thinking signature、Responses item `ProviderState`、Gemini reasoning 的 `Message` 落库再读回并过 `ContextAssembler` | 序列化往返 `Message` 完全一致，所有 `ProviderState` 原样保留，不被过滤丢签名 |
| | Blob GC 与 SQLite 明文检查 | 删除引用后只有无引用 blob 被回收，仍被引用 blob 保留；`context_content_refs`/`content_refs` 走外键索引；写入假 API Key 走全流程后检查 `db` 与 `audit_log` 文件字节均不含 Key 明文子串 |
| | 版本门：手工把 DB `PRAGMA user_version` 设为 `999` 再打开 | 返回 `UnsupportedSchema` 拒开，不改写任何表数据 |
| **事件 Hub 与慢消费者（`session`）** | 订阅者 1 正常读，订阅者 2 建后完全不读，模型连续推 1000 条 delta 与审批事件 | Actor 全程不阻塞、回合正常完成；订阅者 2 被关闭或收到 `LaggedResyncRequired`，重拉快照后与实时状态一致 |
| | `since_seq` 太旧滑出 ReplayRing | 返回 `ResyncRequired`（不伪造断档增量） |
| | 顺序性：assistant 文本 delta 后紧跟 ToolCall | UI 事件序列里 `BlockTextSnapshot`（含完整文本）严格出现在 `ToolCallSettled` / 工具卡事件**之前** |
| **模型网关（`gateway`）——用 `127.0.0.1:0` loopback 测试服务抓包** | mock 服务发 1 个 SSE chunk 后挂起永不关闭连接，用户调 `cancel` | **≤200ms** 回合结算 `Cancelled`（红测：若恢复桌面 `job.await` 等待行为则测试超时失败） |
| | mock 服务返回四协议含 tool call 的流式响应，但 `max_tokens` 截断导致参数 JSON 不完整 | `gateway` 判 `FinishReason::Incomplete`，**0 次工具执行**，持久化说明并提示模型/用户调大 max_tokens |
| | `chat_stream` 四协议出站图片契约测试 | 抓包请求体里不存在全局 `image_store` 读取痕迹；所有出站 `Message` 零 `ImageRef`（`UnresolvedMediaRef` 守卫触发测试单独验证）；`Role::Tool` 的 `Image` 在四协议请求体中都成为真实图片字段而非纯文本占位；旧轮次图片在用户新一轮发言后被 `stale_image_boundary` 剥离；User 图 `[Image #i]` 下标与 Actor `image_index` 映射一致 |
| | 非视觉模型档案（`supports_vision=false`） | 工具列表不含 `read_image`/`render_pdf_page`；PDF 文本层工具仍正常 |
| **文档管道安全（`docs`）** | 构造高压缩比 DOCX zip bomb（几 KB 解压出 300 MB） | 在解压写出达 32 MiB（单条目上限）前中止并报错，内存峰值受控（断言不会完整分配 300 MB） |
| | DOCX `document.xml` 注入 `<!DOCTYPE x [ <!ENTITY ...> ]>` 与嵌套深度 5000 的 XML | 前者立即报 `unsafe_xml_doctype` 拒绝，后者在 depth > 64 拒绝（迭代解析器不爆栈、无 SIGSEGV/栈溢出） |
| | `.docm`（含 `vbaProject.bin`）导入 | 导入拒绝并返回 `macro_document_unsupported`，宏文件不入 CAS |
| | `.docm`/二进制伪装 `.txt`、超大 120 MiB 流伪装声明 10 MiB | 魔数与流式实际字节双重拦截，报错并清理 `.tmp`，DB 无半成品文档记录 |
| | 导入成功但 5 分钟内无模型读取 | `parse_state == "imported"`（原件已落 CAS 持久保存，进程被杀也不丢）；首次调 `read_doc_chunk` 懒解析后转 `ready`；并发同时调 4 次只触发 1 次解析（单飞验证） |
| | 中文 PDF 样张渲染（含内嵌中文字体） | `hayro` 默认字体/CMap 渲染出非空白像素图；记录耗时与输出尺寸供 Phase 1 回填 |
| **桌面运行时零依赖静态证明** | `cargo tree -p qaqh-mobile-core --locked` 依赖图断言脚本（CI Python 脚本） | ① `qaqh-core`/`qaqh-engine`/`qaqh-sandbox`/`qaqh-tools`/`qaqh-ffi`/`qaqh-client`/`qaqh-auth`/`qaqh-mcp`/`qaqh-session`/`qaqh-tool-fs`/`process-wrap`/`portable-pty` 全部计数 == 0；② `gpui*`/`napi*`/`uniffi*`/`jni` 计数 == 0；③ `reqwest` 全图只有 `0.13.x` 一个版本且只经 `qaqh-llm` 链到达；④ `rusqlite` 只有一个版本 `0.44.0`（证明没有 0.41 被拖进来）；⑤ 非 ohos target `ring` 在 `qaqh-llm` 链计数 == 0（按 ADR §G.25 口径核验；`ring` 若被其他非 ohos 依赖传递引入则脚本按 `cargo tree -i ring` 精确查 `qaqh-llm` 闭包而非全图一刀切误伤——建议脚本直接复用 ADR §G.25 写明的闭包范围口径） |

### 10.2 CI 与静态门禁扩展清单

1. **`mobile/crates` 纳入 `scripts/hard-standard-static.sh`**（按 ADR-0106 §B.33 在对应阶段落地）：
   - 禁 `serde(alias`、`legacy_`、`unwrap()`/`expect(`（生产非测试目标）、超 600 行新文件、`#[ignore]`/`dead_code` 增加、`thread::sleep`（非登记测试）、`block_on`（`src/` 非测试模块）；
   - 禁 `pub struct Message`、禁 `pub (struct|enum)` 重名 `gate-4` 12 符号；
   - 禁在 `qaqh-mobile-core` import `qaqh_tool_core::tool_api`、`qaqh_config_schema::policy`、`qaqh_config_schema::image_store`、`qaqh_config_schema::platform::{data_dir, home_dir, ensure_data_root, push_data_root}`；
   - 禁在 core 代码与注释里出现静态门禁禁词（含 V2 线缆词、`/ringing/v2`、`driver` 抢占词等——把脚本词表对齐后直接跑）。
2. **`scripts/check-mobile-deps-stable.py`**（ADR §J.32）：
   - 校验 `mobile/Cargo.lock` 的 `gpui`/`gpui-pre`/`reqwest`/`rusqlite` 唯一版本约束、非例外依赖无 `-beta/-rc/-alpha/-dev`、非例外直接依赖等于 crates.io `max_stable_version`（后端先行阶段 UI 依赖未进 workspace 时自动只检查当前 lock 中存在的包，不做不存在包白名单豁免）。
   - 后端 crate 红线：`qaqh-mobile-core/Cargo.toml` 直接依赖列表**不包含** `reqwest`（即便 lock 里因 `qaqh-llm` 存在 `reqwest 0.13`，core 自己 Cargo.toml 也不能声明它）。
3. **Manifest / `module.json5` 权限白名单脚本（新写，几十行 Python）**：
   - Android：解析 `android/app/src/main/AndroidManifest.xml`（排除 GPUI 合并前上游 manifest？——以 **Gradle `:app:processDebugMainManifest` 合并后的 final manifest** 与源 manifest 双层校验最稳：最终合并 manifest 里 `<uses-permission android:name>` 集合 ⊆ 白名单；禁 `MANAGE_EXTERNAL_STORAGE`、禁 `SEND_SMS`、禁 `CALL_PHONE`、禁 `READ_SMS`、禁 `READ_CONTACTS`（首期）、禁任何 AccessibilityService/NotificationListenerService 组件声明）。同时校验无 `uses-feature` 声明 `android.hardware.*` 为 required。
   - 鸿蒙：解析 `module.json5` 的 `requestPermissions[].name` 集合 ⊆ 白名单；codelinter + 文本扫描禁 `picker.PhotoViewPicker`/`PhotoSelectOptions` 废弃类、禁 `http.createHttp(`（业务与桥层 HTTP 直连）、禁 `@deprecated` 调用（ADR §J.31）。

---

## 11. 后端核心先行落地路线（B0–B4，与 UI 轨道解耦）

按你的定位（**当前主要只做后端核心**），建议把 `qaqh-mobile-core` 拆成 5 个可独立验收的小步 PR（每步 Windows 宿主测试全绿后再推进下一步；全部不依赖 GPUI、不依赖 Android 设备、不依赖鸿蒙上游适配进度）：

| 阶段 | 范围与产出 | 前置/并行事项 | 验收门（全绿才合并） |
| --- | --- | --- | --- |
| **B0：workspace 与 `qaqh-llm` TLS/预算基座** | ① 清理空目录 `mobile/mobile-core/`；② 建 `mobile/Cargo.toml`、`mobile/.cargo/config.toml`、`crates/qaqh-mobile-core`（真实 `lib.rs`/`error.rs`/`config.rs`，非空壳）；③ 扩展 `scripts/bump-version.py` 与 `justfile`/`AGENTS.md` 6-workspace 描述并验证 `just bump` 幂等；④ `qaqh-llm` §G TLS 分治改造（`rustls-no-provider` + target-split `rustls` + `ensure_crypto_provider()` + `webpki-root-certs` + 修 `models_probe.rs:412` 走同一 TLS client）；若 Owner 拍板 P-2，同步加 `chat_stream_with_options` 并直接用它（推荐一次到位，省得先写临时字节护栏再删） | 运行前检查内存与磁盘（`AGENTS.md` 资源规则）；每次 `cargo` 前跑 `scripts/cargo-guard.ps1`；交叉 target 用 `rustup target add --toolchain nightly-2026-12-02` 装齐 | `qaqh-llm` **单 crate 独立** `cargo test -p qaqh-llm` 全绿（不靠 workspace feature 掩盖 crypto provider 未装）；Windows host `ring` 在 `qaqh-llm` 链 = 0；`qaqh-mobile-core` 在 Windows `cargo test -p qaqh-mobile-core --locked` 跑通；`cargo tree` 无禁用 crate |
| **B1：持久层 `store/` + CAS + 崩溃恢复 + `domain`** | SQLite 专用线程与连接 PRAGMA、`user_version=1` 迁移、全部核心表、CAS 分桶写入与 GC（`content_refs`）、文档/分块/模型档案表、启动崩溃恢复事务、审计表与密钥明文不落盘验证 | 无外部前置 | §10.1 存储分组用例全绿（含崩溃注入恢复、孤儿 ToolCall 补齐、`StaleCursor` 雏形、user_version 999 拒开）；文件均 <600 行 |
| **B2：`fs/` + `perm/` + `tools/` 运行时 + R0/R1/R2 内置工具 + `MockPlatformBridge`** | VFS 解析与挂载、沙箱原子写与乐观锁、外部句柄抽象、`PermissionEngine`（`GrantStore`/`effective_answer`/`ExecutionTicket`/`ApprovalCoordinator` 模态队列/超时与后台策略）、平面 B OS 能力状态机与 UI 按钮深链门、生物识别门、工具运行时（`deny_unknown_fields`、预算外置、批次分组并发与模态串行）、§8.4 工具集中**不依赖文档解析全部格式的部分**与 `MockPlatformBridge` | B1 | §10.1 VFS、提权、OS 能力/生物识别分组全绿（含 ADR-0089 反证、拒绝零副作用、双击幂等、参数防伪造、禁自动跳设置断言） |
| **B3：`docs/` 文档管道 + 文档/页图工具补齐** | 流式导入与魔数嗅探（`.docm`/zip bomb/XXE 防线）、`lopdf` 文本上限抽取、`hayro` 页图渲染、`quick-xml` 薄 OOXML 读写、`calamine` 表格分块、懒解析单飞与 `doc_chunks` CAS、搜索防 ReDoS、`read_doc_chunk`/`search_doc_text`/`render_pdf_page` 等文档工具接入 `ToolRegistry` | B2 | §10.1 文档安全用例与懒解析单飞用例全绿；中文 PDF 渲染样张数据（耗时/RSS 峰值增量/APK `.so` 体积增量）形成简短实测记录写入 PR 描述或 ADR 验收记录（**只报实测数字，未真机跑的项明确标宿主基准**） |
| **B4：`gateway/` + `context/` + `session/` Actor 完整 agentic loop + `api/` 门面冻结** | BYOK 非密档案 + `SecretVault` 集成、probe 模型自检与能力档案入库、`chat_stream` 包装（取消立即 drop、看门狗、重试）、`context` 媒体水合与压缩水位线、Session Actor 输入队列/回合预算闸/审批路由、快照+`seq`+ReplayRing+16–33ms 合帧与慢订阅者重同步、`MobileCore` 公开命令/订阅 API 定稿 | B1–B3（B3 可并行，接口在 B2 后冻结） | §10.1 存储/事件 Hub/网关/上下文全链路 mock SSE 端到端测试（模拟“用户发 PDF 提问 → 模型调 `search_doc_text` → `read_doc_chunk` → R1 保存总结草稿触发审批卡 → 用户批准 → 写文件成功 → 模型总结回复 → 用户下一轮提问旧图片被 stale 剥离”全链路在 Windows 宿主跑通）；同 PR 与后续 GPUI 轨道约定根视图对接 API，公开 API 冻结后小步演进 |

> **与 Android 原子切换 PR 的关系**：
> ADR §B.9 规定删除 `core/crates/qaqh-ffi` 的时机是“Android 新 GPUI 链路 CI 跑绿（宿主 Rust 测试 + cargo-ndk 交叉编译 + Android assembleDebug + 核心桥测试）的同一 PR”。后端核心先行（B0–B4 纯宿主测试）**不提前删除 `core/crates/qaqh-ffi`**，把它留给后续 `qaqh-mobile-android` 真机链路验收 PR 原子删除——与 ADR 完全一致，不会把仓库留在半坏状态。
> **关于 `qaqh-llm` TLS 改造对桌面 `core` 的影响面**（ADR §4.2.5 已提示）：把 `qaqh-llm` 改为 `rustls-no-provider` 后，桌面 `core` 里任何绕过 `qaqh-llm` 自建裸 `reqwest::Client` 且依赖默认 crypto provider 的代码都需要核查。B0 阶段跑 `qaqh-llm` 单 crate 测试 + `core` 内消费 `qaqh-llm` 的相关定向测试（按 `cargo guard` 限流执行，不全仓盲跑重构建）确认桌面侧无回归；同时注意 `ring` 不能因此出现在非 ohos 的 `qaqh-llm` 链。

---

## 12. 需 Owner 拍板的决策点与 ADR-0106 建议补充清单

以下事项在 ADR-0106 v2 中没有明确写死，或实施时会发现原文表述与代码现状存在细小出入。建议 Owner 逐项确认（每项给出推荐默认值，若全部认可推荐值，可直接按此落 Phase 0-A / 后续实现并在 ADR-0106 修订记录中追加 v2.1 小节，或另立窄 ADR）：

| 编号 | 决策点 | 推荐默认值（建议直接采纳） | 需要调整 ADR-0106 的位置 |
| --- | --- | --- | --- |
| **P-1** | 后端核心先行时 `mobile/Cargo.toml` 首批 `members` 是否可以先只含 `crates/qaqh-mobile-core`？磁盘残留空目录 `mobile/mobile-core/` 处理 | **可以先只含 `qaqh-mobile-core`**（真实实现非空壳；`qaqh-mobile-ui-gpui`/`qaqh-mobile-android` 由各自有真实代码的 PR 追加进 `members`，与 ADR 对鸿蒙“不预建空壳 crate”的原则一致）。**删除**空目录 `mobile/mobile-core/`，严格用 `mobile/crates/qaqh-mobile-core` 路径 | 修订 Phase 0-A 第 290 行“首批只含三个真实 crate 目录”为“按各 crate 真实代码落地先后加入 members（禁止预建空壳），`qaqh-mobile-core` 可独立先行” |
| **P-2** | 是否给 `qaqh-llm` 增加公开 `chat_stream_with_options`（或等价可选预算参数入口），让移动端收紧 `roomy_response_limits`（当前写死 64 MiB body / 32 MiB SSE event / `retain_raw = true`）与总超时、原生 `CancellationToken` | **加**。做成纯增量公开函数，原 `chat_stream` 委托调用且默认参数不变（桌面行为零回归）。移动端直接用收紧预算（`max_body_bytes = 16 MiB`、`max_sse_event_bytes = 8 MiB`、`max_tool_argument_bytes = 512 KiB`、`retain_raw = false`）与原生取消，不写临时外层字节护栏 | §E.18 `gateway/` 条目补充公开函数名；Phase 0-A `qaqh-llm` 改造清单加上该项（与 §G TLS 同 PR） |
| **P-3** | 首期 Manifest / `module.json5` 权限白名单最终集合 | Android：`<uses-permission>` 仅 `INTERNET`（若首期接本地完成通知则加 `POST_NOTIFICATIONS`，声明不弹窗）；`android:allowBackup="false"`。鸿蒙：`ohos.permission.INTERNET`（若导入要包鸿蒙 `ContinuousTask` 则加 normal 权限 `ohos.permission.KEEP_BACKGROUND_RUNNING`）。CI 用**白名单**断言（合并后 manifest + `module.json5`），同时禁硬件 `uses-feature` | §F.21 补“采用白名单而非仅黑名单”与 `INTERNET` 出站客户端必要说明；补 `allowBackup=false` 与分享 `FileProvider` 仅暴露专用 `share_cache` 目录的安全要求 |
| **P-4** | 剪贴板与生物识别首期边界 | ① **不注册模型 `clipboard_read` 工具、不声明 `READ_PASTEBOARD`**；粘贴由用户在 UI 输入区显式完成，core 只接收最终文本。② 生物识别门 trait 与状态机完整实现，首期默认仅对用户在设置里显式开启“导出前需身份验证”的 R2 导出动作启用（默认关闭以免频繁打断，开启后失败绝不回退 Noop） | §F.21 剪贴板条款明确“工具面不提供 `clipboard_read`”，§F.22 生物识别说明首期启用范围 |
| **P-5** | 首期工具表是否包含“生成 Word 文档导出” | **建议包含** `export_text_as_docx`（将指定文本或 `/workspace` 的 `.md` 草稿经薄 OOXML 写成标准最小 `.docx` → 走 `SystemPicker` 另存为导出，R2 系统闭环）。否则 ADR §E.19 写了“DOCX 读写”而首期模型只能读不能产出 Word，能力略不完整；成本仅是已写好的 OOXML writer + 1 个薄工具。若你希望首期工具极简，也可延后到 B4 之后的小 PR | Phase 1-A 工具清单补一行（若采纳） |
| **P-6** | Android fd 传递的所有权与鸿蒙分块流读取契约 | 采纳 §6.5 契约：Android 优先 `detachFd` 后**所有权唯一移交 Rust `File`（RAII）**，禁止桥侧二次 close；兜底虚拟 Provider 用容量 4 的有界背压队列。鸿蒙用 ArkTS 模块级 registry 托管打开的文件句柄、后台 worker/taskpool 预读有界 chunk 给 Rust `ReadStream`，close 责任在 ArkTS `finally` | 写入 ADR §D.15/§D.16 的 `PlatformBridge` 实现要点，防后续宿主实现者写出 double-close 或 OOM |
| **P-7** | 后台模型回合宽限策略 | App 切后台后当前在飞模型回合给 `60` 秒宽限期完成（完成发通用文案本地通知，不含正文）；宽限到期仍未结束则按取消结算保留已落库部分并标不完整；**后台期间一律不执行 R1/R2/R3 新外部副作用与系统 Picker** | §F.21 后台克制条款补具体数值与边界 |

### 未来必须另立专项 ADR 的事项（本设计与 ADR-0106 均不默认放行）

- 手机 Shell / 本地代码执行沙箱（若做，必须基于独立隔离环境如 Android `IsolatedProcess` 或纯 Wasm 沙箱重做隔离挂载，**禁止在 App 主进程裸 spawn `sh`**，见 §7.8 旁路分析）。
- 跨应用 GUI 操控 / 无障碍服务 / Shizuku / Root / 自连 ADB（涉及受限设置、商店无障碍审核、特权租约、物理打断急停等完整新安全域）。
- R3 通讯录/日历直接读取工具与对应运行时权限声明（日历创建若做优先评估系统 `ACTION_INSERT` 预填界面免权限闭环）。
- 远程 StreamableHTTP MCP（禁 stdio 子进程 MCP；HTTP client 必须复用统一 TLS 工厂与 R2 审批门）。
- 跨设备互动（桌面 ↔ 手机轻量 `quinn` QUIC 承载 RingingV3 `postcard` 精简子集、设备配对身份与 `PROTOCOL_REV` bump）。

---

## 13. 本次分析与设计的验证声明（诚实边界）

- **本次实际完成（已验证）**：
  - 完整阅读 `mobile/README.md`、`docs/eval-gpui-ohos-and-gpui-mobile.md` 关键章节、`docs/adr/0106-mobile-autonomous-rust-core-and-bindings.md` v2 全文、`ADR-0089`、`ADR-0092` 头部与决策部分、根 `AGENTS.md` 与 `Plan.md`。
  - 直接读取并核查了 `../core` 下 `qaqh-llm`（`lib.rs`、`gateway.rs`、`cancel.rs`、`stream.rs`、`adapter/mod.rs`、`adapter/android_certs.rs`、`adapter/endpoint.rs`、`adapter/openai_chat.rs`、`chat_sdk.rs`、`messages_sdk.rs`、`gemini_sdk.rs`、`responses_sdk/projection.rs`、`sdk_common.rs`、`models_probe.rs`、`transport.rs`）、`qaqh-config-schema`（`Cargo.toml`、`build.rs`、`platform.rs`、`policy.rs`、`image_store.rs`）、`qaqh-tool-core`（`lib.rs`、`tool_def.rs`、`tool_payload.rs`、`model/mod.rs`、`tool_api/context.rs`、`tool_api/descriptor.rs`、`Cargo.toml`）、`qaqh-session`、`qaqh-engine`（`Cargo.toml`、`provider_job.rs`、`provider_stream.rs`、`context_manager.rs`、`context_usage.rs`、`context_compact.rs`、`interaction_broker.rs`、`spill_gate.rs`）、`qaqh-tool-fs`（`Cargo.toml`、`lib.rs`、`sandbox_fs.rs`、`read_image/mod.rs`）、`qaqh-sandbox`、`qaqh-mcp`、`qaqh-tool-web` 的源码与依赖声明，以及 `scripts/hard-standard-static.sh` 的 gate-1/3/4/6/8/9/10 规则文本和 `core` git 历史（`b2e04e7d` 旧移动端删除提交）。
  - 执行 `git fetch origin` 确认工作区基于最新 `origin/main`（`7739f426`）且无并发冲突。
  - 产出本文档并在 `mobile/README.md` 配套材料区加入索引链接。**未改动 `../core`、未删除任何目录（含空壳目录）、未创建 `Cargo.toml` 或任何 Rust 代码**。
- **本次未做（明确不冒充完成）**：
  - **未运行任何 `cargo build` / `cargo test` / `cargo tree`**（尚未创建 crate；下文涉及的 crate 版本号中，非 ADR 已锁定基线的部分需在 B0 实施时按 `max_stable_version` 在线核实后精确锁 `=` 写入）。
  - 未在 Android 设备/模拟器或鸿蒙设备上实测 SAF fd、Picker 授权时长、fd 生命周期、`hayro` 中文字体真机渲染效果与 RSS/包体积、Keystore StrongBox/Asset Store 属性兼容性；这些均列入 B0–B4 与后续真机轨道验收项，不在本文冒充已验证结论。
  - 文中 Rust trait/函数骨架为**接口设计契约**，非已编译代码；正式实现需按 `schemars 1` 实际 API、`zip 9.10` / `quick-xml 0.43` / `lopdf 0.48` / `hayro 0.10` / `calamine 0.41` 锁定版本的真实 API 编译校准。
