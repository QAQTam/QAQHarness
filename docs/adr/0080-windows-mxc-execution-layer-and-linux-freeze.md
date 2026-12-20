# ADR-0080 Windows 执行层采用 MXC ProcessContainer，Linux/macOS 冻结

- **状态**: 已采纳（未实施）· 2026-12-20（所有者指示第二阶段 Windows 优先；实施本 ADR 后改为 `已实施`）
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
