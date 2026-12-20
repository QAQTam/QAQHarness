# ADR-0080 Windows 执行层采用 MXC ProcessContainer，Linux/macOS 冻结

- **状态**: 已实施（核心；偏差、未验与残余见 §实施记录）· 2026-12-21
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（本轮对话明确指示：Windows 优先落地；Linux/macOS 冻结至 release 后再安排 Linux）
- **来源**: ADR-0079（S1–S6 研判）、审计 r2 §10 / §11、三份 MXC 研判报告
- **关联**: 显式取代 ADR-0076（自研 AppContainer 路线）、ADR-0077（ACL ledger 回收）；采纳 ADR-0079 的条件性建议；承接 ADR-0073（证明单一权威）、ADR-0074（授权最小化）、ADR-0075（受保护路径单一来源）

## 背景

ADR-0079 完成 MXC v1.3.0 三路研判：Windows ProcessContainer 在本机实测能提供读写路径隔离、默认网络拒绝（含 loopback）与进程树终止；但存在 #1822 嵌套受保护路径绕过、无强制执行回执、无 overlay/COW、UI 默认值与开发工具冲突、release 遥测等问题，因此当时未达到审计 §11.4 的正式采纳门槛。

所有者于 2026-12-20 指示：先完成第一阶段合入与清理，随后进入第二阶段并**优先确保 Windows 落地**；Linux/macOS 先冻结，Linux 待 release 后另行排期。MXC 是 Windows 执行层唯一选定路线，不再另行实现自研 AppContainer。

## 决策

1. **Windows 唯一后端：MXC ProcessContainer（Rust SDK，进程内）**
   - 固定 `mxc-sdk = "=1.3.0"`、`default-features = false`，仅作为 Windows target 依赖；每次请求显式使用 `Containment::ProcessContainer(ProcessContainerConfig)`，不使用 `Containment::Process` 的抽象自动选择。
   - `SandboxBackend::Auto` 在 Windows 解析为 MXC ProcessContainer；删除 `WindowsToken`、`WindowsRedirect` 两个旧后端枚举及所有旧后端实现，不保留兼容别名、回退路径或双后端。
   - 后端不可用、策略校验失败、自检失败、证明缺失/失效：本次不进入沙箱，也不自动裸跑；转逐条提权审批并明确标注“将在沙箱外运行”。只有用户显式批准才可在沙箱外执行。
   - MXC 是 TCB 的一部分。升级 SDK、改变策略模板或后端 shape 必须重新自检并重新签发证明。

2. **证明仍由 QAQH 自建，MXC 的 probe 不是证明**
   - `EnforcementProof` 仍只能由 `qaqh-sandbox` 内部签发，字段私有、无公开构造、无 `Default`/`Deserialize`，下游只读消费。
   - 证明来源必须是当前进程内、与生产策略**同形**的真实行为探针：正对照（授权写入/读取成功）与负对照（越权写/受保护路径写/未授权读被 OS 拒绝），并核对宿主侧文件未变化；网络维度按可控 loopback 监听实测默认拒绝，若无法建立负向测试则如实降级为 `NotVerified`，不得显示“已实测”。
   - `probe()`、`platform_support()`、`available_backends()`、SDK `warnings` 只能用于诊断/自检前置，不能单独作为“已实测”依据。
   - 真实运行返回 `BackendUnavailable` / `PolicyValidation` / `MalformedRequest` / `UnsupportedContainment` / `BackendError` 或安全类 warning 时，本次拒绝且撤销证明；绝不降级重试裸跑。

3. **受保护路径采用 MXC v1.3.0 可安全表达的形态（接受 ADR-0079 的 B4 取舍）**
   - 受保护项只以“可写根的直接子项 / 顶层文件”表达：`.git`、`.qaqh` 整目录只读（保留正常读取/工具可用）；`qaqh.db`、`qaqh.db-wal`、`qaqh.db-shm`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、会话目录等顶层文件/目录直接拒绝。
   - 策略生成器不得向受保护路径的后代生成 rw/ro 授权；缺失的受保护目标必须预创建占位或整项拒绝，不能依赖“路径不存在所以不保护”。
   - 因 #1822（改名祖先绕过嵌套 ro/deny）在 v1.3.0 复现，本版本的保证范围**仅限可写根的直接子项**；仓库嵌套子目录里的 `.git` 等不在此保证内。生成器必须拒绝与受保护路径形成“祖先可写 + 后代保护”的已知不安全授权；不得对外宣称任意嵌套路径都受保护。
   - 工具链只读目录（如 Node.js、Cargo/Rustup、Git 配置）由显式受审清单授予；`~/.ssh`、浏览器配置、凭据目录永不授予，存在时显式拒绝。

4. **不保留 ProjFS 回滚语义**
   - MXC ProcessContainer 直接写宿主，没有 overlay/COW/discard/merge。接受 ADR-0079 的取舍：沙箱内写入立即可见，异常/超时不会自动回滚。
   - 同一实施窗口删除 `WindowsRedirect`、ProjFS 回调、`Turn`/`merge`/`discard` 与旧 UI 对“可回滚”的承诺；任何产品文案不得再承诺沙箱写回滚。

5. **UI / 遥测 / 分发的已知取舍**
   - 为保证常见开发工具可用，跨后端 `UiPolicy.disable = false`（不启用 Win32k 全禁），保留 `clipboard = None`、`allow_input_injection = false`，并保留 ProcessContainer 原生 UI 配置；不得宣称 Win32k 已全禁，桌面隔离的真实范围以实测和报告为准。
   - 构建与运行环境必须设置 `MXC_TELEMETRY_COMPONENT_PATH=""` 使 Required 遥测不可路由；CI/发布检查该变量、产物依赖与 MIT 许可声明。若未来要开启遥测或再分发额外二进制，须另立 ADR 由所有者签批。
   - 禁止 `--audit`、`CaptureDenialsMode::Allow`、`permissiveLearningMode`、实验后端、`v1::dev` 原始 JSON 路径、`SpawnStdio::Inherit` 等放宽/越权入口。

6. **首版 Windows 沙箱会话使用管道，不承诺 PTY**
   - Rust SDK 的 `spawn_with_pty` 不支持 ProcessContainer。第二阶段 Windows 沙箱执行使用 `spawn` 的独立 stdin/stdout/stderr 管道，交互式 `exec_session` 支持写 stdin、等待、终止树与读取输出；不提供 PTY/resize 语义。需要真实 PTY 的非沙箱提权会话保持原有路径并明确标注在沙箱外。
   - ConPTY/外部 executor 方案不在本阶段承诺范围内；若后续要支持，须另立切片并保持 B3 环境分离与 fail-closed。

7. **Linux / macOS 冻结**
   - 本阶段不新增、不重构 Linux bwrap/Landlock/seccomp 包 C 实现，不接入 MXC 的 Linux 后端，不扩展 macOS。Linux 既有测试与 CI 基线保持可运行，但不作为本阶段的扩展目标；Linux 展开留到 release 之后另行排期。
   - 受保护路径的跨平台单一来源仍可供后续 Linux 使用；本阶段只保证 Windows 执行层落地。

8. **旧 Windows 实现同一窗口物理删除**
   - 删除 `WindowsToken` / `WindowsRedirect` 后端枚举、受限令牌、capability SID、DACL/ACL ledger、私有桌面、ProjFS/redirect、旧 `win/**` 后端原语（路径规范化逻辑先迁入新 `path_policy` 模块再删旧文件）、`sbx_bypass.rs` 旧实现及其专用测试。
   - 用“策略生成器 → MXC 行为”的集成反证与 B12 守卫替代旧原语单测；不为将被删除的实现补测试。

## 实施验收标准

1. Windows 上 `SandboxSpec.enabled` 的普通执行只能进入 MXC ProcessContainer；后端/策略/自检失败只能 fail-closed 转审批，无任何旧后端或无沙箱自动回退。
2. 证明只能由真实行为自检签发；未自检、自检失败、进程重启、策略形状变化后 `Unsupported`/`Unverified` 状态如实反映，`Unclassified` 不自动放行。
3. 顶层 `.git`/`.qaqh` 的写/删/改名被拒且正常读取可用；`qaqh.db` 等受保护顶层文件不可读写；缺失目标占位后不可创建；越权工作区外写入被拒；默认网络（含 loopback）被拒。
4. 旧 Windows 后端标识符与实现从生产源码消失；B12 守卫与 MXC 专项守卫有红→绿证据；CI 的 Windows 基线重新纳入 `qaqh-tools` 单测与 MXC 集成套件（或明确记录仍不能纳入的既有红灯及原因）。
5. 受影响的定向 `cargo check` / `cargo test` 与 Windows 实机证据齐全；未验项（长驻泄漏、重解析点/硬链接/8.3/ADS、提权 token、release 遥测实网、真实 GUI 交互等）如实列出，不写成已通过。
6. 实施完成后把本 ADR 状态改为 `已实施`，并同步审计 r2 §11 与 ADR README 索引；在此之前不得把本 ADR 描述为“已完成”。

## 证据与关联文档

- ADR-0079：[MXC 作为 Windows 执行层：有条件的采纳提议](0079-mxc-windows-execution-layer-conditional-proposal.md)
- 事实与成本：[facts-report.md](../../spike/mxc/facts-report.md)
- 边界与设计：[boundaries-report.md](../../spike/mxc/boundaries-report.md)
- 实机 POC：[poc-report.md](../../spike/mxc/poc-report.md)
- 审计：[sandbox-security-audit.md](../../sandbox-security-audit.md) r2 §9–§11
- 测试交接：[sandbox-test-handoff.md](../../sandbox-test-handoff.md)

## 实施记录（2026-12-21）

核心落地提交：`71a34cb2`（qaqh-sandbox MXC 策略/证明/执行与旧 `win/**` 删除）、`75a7cfd3`（协议/UI 投影）、`a010f2bc`（qaqh-tools 执行层迁移）、`034679f9`（协议 `protocol_rev 13→14`），均已合入集成分支；本 ADR 随集成分支合入 `main`。`main` 未 push。

### 已落地并实测

- Windows `SandboxBackend` 只保留 `WindowsProcessContainer`（`Auto` 解析到它），`mxc-sdk = "=1.3.0"`、`default-features = false` 仅为 Windows target 依赖。物理删除 `qaqh-sandbox/src/win/**`、`sbx_map.rs`、`qaqh-tools/.../sbx_bypass.rs`、`redirect_guard.rs` 及旧 Windows 集成测试。生产源码中旧 `WindowsToken`/`WindowsRedirect`/TokenPlane/RedirectPlane/ProjFS 标识符为 0（协议负向测试保留旧字符串）。
- 新 `path_policy`（严格拒绝相对/`.`/`..`/ADS/8.3/DOS 设备/`\\.\`/`\\?\GLOBALROOT` 等）、`protected_paths`（单一清单，顶层 `.git`/`.qaqh` 只读，DB/信任/会话文件与凭据目录拒绝，缺失占位）与 `mxc::policy`（唯一命名 `mxc_sdk` 的生产模块）。每次显式 `Containment::ProcessContainer(Default)`；默认网络 egress/ingress/host-loopback 全拒，`NetworkPolicy::Allow` 仅放开 egress；`UiPolicy.disable=false`、clipboard/input-injection 关闭；环境显式且不继承用户默认块；禁止 dev/permissive/audit/Allow-capture/PTY/Inherit。
- 证明只由当前进程内、与生产同形的真实 MXC 行为探针签发（写/读正负对照 + 默认 loopback 负对照）；私有字段、无公开构造/Default/Deserialize，新增只读写/读/网络维度查询。未自检、失败、新一轮开始或真实运行错误/安全 warning 后证明失效；`status()` 改为纯读取，不再在 `Idle` 偷偷 start。`qaqh-tools::exec_admission` 的自动放行仍只消费 `enforcement_proof()` + `is_current` + `covers_exec`。
- Windows 一次执行走 `mxc::run_blocking`，交互式 `exec_session` 走 `mxc::spawn` 管道会话（stdin/stdout/stderr、try_wait/kill/wait、有界 Drop、scratch 清理）；`stdin_supported` 与 `tty` 解耦，MXC 会话的 `tty` 如实为 false。没有 PTY/resize，`\u{3}`/interrupt 为 kill。`tty=true` 的 Windows 沙箱一次执行返回 `sandbox_tty_unsupported`，绝不裸起 ConPTY；非沙箱/显式提权 PTY 保持原路径。
- 执行失败返回 typed、非重试工具错误（`sandbox_unavailable`/`sandbox_policy_rejected`/`sandbox_security_warning`/`sandbox_execution_failed` 等），不伪装 completed(-1)，不回退旧后端或裸跑。`qaqh-protocol::SandboxBackendView`、`qaqh-core` 映射、桌面标签/空态同步为新后端；桌面文案只在 `Completed && bool` 时称“已实测”。
- 新增 `scripts/sandbox-b12-guard.sh` 并接入 CI 的 `sandbox-tools-baseline` job：检查旧路径/旧标识符=0、MXC 精确 pin 与 Windows-only 依赖、`mxc_sdk` 仅出现在 `mxc/policy.rs`、无禁用放宽开关/fail-open `unwrap_or(true)`。CI 顶层 env 固定 `MXC_TELEMETRY_COMPONENT_PATH=""`。

### 前端检测闭环补齐（2026-12-21）

- 修正 `mxc_platform` 预检失败的修复提示：不再声称“只能转沙箱外审批”，改为如实说明不签发隔离证明、不会回退裸跑，普通批准仍须进入 MXC 沙箱，只有显式提升权限并获逐条批准才在沙箱外运行。
- 桌面端进入「全局策略」页时显式发送 `StartSandboxPreflight { force: false }`：`Idle` 自动启动首轮，运行中或已有终态时复用当前快照，不再依赖用户先点“重新检测”；`SandboxPreflightStatus` 本身保持纯读取，不恢复查询副作用。
- 运行中保留 250ms 轮询与 80 次上限；进入终态后，只要该页面仍在前台，每 2s 轻量查询一次，并为待发查询加页面可见性、请求代次与单飞校验，离开页面即停止续约。运行期后端错误把服务端报告降级为 `Failed` 后，已打开的页面会自动显示失败。
- 桌面端补充渲染报告级 `remediations` 中未被步骤级建议覆盖的条目；运行期证明失效时不再出现“检测未通过、所有步骤仍显示通过且没有原因”的误导界面。

### 实施偏差与残余（不得视为已满足）

1. **证明缺失不自动转为“沙箱外批准”**：原始草案写的是“证明缺失/失效 → 不进入沙箱、转逐条提权审批”。落地采用更保守且不退化的语义：证明只 gates 自动放行；无证明时普通审批仍在 `SandboxSpec.enabled` 的 MXC 沙箱内执行。只有模型显式 `with_escalated_permissions=true` 并获逐条审批才用 `disabled()` 在沙箱外执行。后端/策略在实际启动时失败会返回 typed 错误，不自动改走裸跑；本阶段未实现“运行时失败自动再弹一轮沙箱外审批”。
2. **证明未做 per-spec 形状哈希**：证明绑定当前进程、后端（`WindowsProcessContainer`）、SDK 版本与同一策略生成器；每次真实请求仍重新生成并校验完整策略。未对“任意 spec 字段变化”计算哈希并失配证明；该项作为后续契约增强保留。`SkipPermissions` 既有直接放行语义未改动（仍属用户显式选择的全局模式）。
3. **daemon 启动时仍不自动 preflight**：证明只由显式配置 RPC 触发（生产链路为 `preflight::start`）；桌面端进入「全局策略」页会自动发送非强制首检（运行中/终态复用快照），但 daemon 冷启动后若用户从未打开该页或调用 RPC，仍无证明，只会转人工审批（命令仍在沙箱内执行），不会自动放行。daemon 启动时的自动首检仍未实现。
4. **审批 UI/协议未扩展字段**：未新增 `PermissionRequestView.outside_sandbox` 等机器可读字段，未实现独立“本次开网”勾选项（属 ADR-0074 包 A 遗留的协议/UI 半边）。现有审批视图只显示既有 reason/consequence/风险文本。
5. **CI 范围**：GitHub-hosted `windows-latest` 上 MXC ProcessContainer 是否可用未验证，故本阶段只新增静态守卫与遥测环境；真实 MXC 集成测试（`qaqh-sandbox --test mxc_windows`、`qaqh-tools` MXC 测试）目前有 Windows 11 26H2 实机证据，未设为 GitHub-hosted 阻塞门禁。Windows `qaqh-tools --lib` 基线红灯已消（见验证），是否恢复为 CI 阻塞门禁仍需在具备 MXC 的 runner 上验证。
6. **桌面未做真机 GUI 验收**：`qaqh-gpui-shell` 的 `--lib --tests` 检查通过，`sandbox_ui::tests` 7 passed；但真机 GUI 启动、握手与视觉验收仍未执行。
7. **MXC 能力边界与未验项**：仅保证可写根直接子项；不接受任意嵌套保护。PTY 不支持。未验：长驻/高并发泄漏与进程树完整排空确认、重解析点/junction/硬链接/8.3/ADS 的实测逃逸、提权 token、UI 剪贴板/注入/真实桌面、DNS/公网真实外联、release 遥测实网、ProjFS×MXC（已知 #1994；本路线已删 ProjFS）。GitHub Actions Ubuntu/macOS 未在本轮新跑。
8. **Linux/macOS 冻结**：Linux 代码/CI 基线未扩展；macOS 未动。Linux 的包 C 展开留待 release 之后另排期。

### 验证摘要（Windows 11 Pro 26H2 build 26300.10253，`-j1`、非 release、`MXC_TELEMETRY_COMPONENT_PATH=""`）

- `cargo check -p qaqh-sandbox -p qaqh-config -p qaqh-tools -p qaqh-engine -p qaqh-core -p qaqh-protocol`：通过。
- `qaqh-sandbox`：`--lib` 37 passed；`--test mxc_windows` 7 passed（真实 MXC）；`--test enforcement_proof` 1 passed。
- `qaqh-protocol`：40 unit + 6 integration passed；`PROTOCOL_REV=14`。
- `qaqh-tools`：`--lib` 501 passed / 0 failed / 0 ignored（含真实 MXC 下 pwsh 嵌套管道测试由旧基线红转绿；`web_fetch` 旧期望 `resource_missing` 与当前严格解码的 `field_violation` 对齐后转绿）；`sandbox_pkg_a_admission` 集成 1 passed。
- `qaqh-engine --lib tool_job::`：36 passed（仍按既有登记跳过 `settlement_failure_tests` 的既有红项）。
- `qaqh-core --lib v3_bridge::config_account::sandbox::tests::map_report_preserves_fields_and_statuses`：1 passed。
- `bash scripts/sandbox-b12-guard.sh`：OK。
- 已知未跑：全 workspace 测试、`settlement_failure_tests`、真机 GUI、跨平台 runner；不得把本记录解读为全仓全绿。

### 前端检测闭环验证补充（2026-12-21）

- 旧 MXC 平台修复提示的反证测试先实际失败（`assert!(...contains("不签发隔离证明"))`，exit 101）；替换文案后专项测试通过。
- `qaqh-sandbox --lib -- --test-threads=1`：38 passed / 0 failed（含新增的提示语回归测试）。
- `desktop && cargo check -p qaqh-gpui-shell --lib --tests -j1 --locked`：通过，无 warning。
- `desktop && cargo test -p qaqh-gpui-shell --lib sandbox_ui::tests -j1 --locked`：7 passed / 0 failed（新增非强制首检请求、终态 2s 刷新节奏、运行期证明失效原因渲染回归测试）。
- 本补充未新增或修改线缆字段，也未改变自检请求/响应结构；未做真机 GUI 运行与 daemon 冷启动自动首检。
