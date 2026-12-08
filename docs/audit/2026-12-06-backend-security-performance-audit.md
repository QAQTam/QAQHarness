# 后端安全与性能审计报告（2026-12-06）

> 审计对象：`core/` 后端（`qaqh-transport` / `qaqh-protocol` / `qaqh-core::v3_server+v3_bridge` / `qaqh-sandbox` / `qaqh-config::{hooks,secrets}` / `qaqh-auth` / `qaqh-session::db`）
> 版本基线：`27.0.0-alpha.2`，分支 `feat/27.0-e2-3-desktop-plugin-workbench` @ `a7bd08b4`
> 审计方式：**静态代码审计**（逐行阅读 + ripgrep 交叉核对），未运行 PoC / 基准测试
> 严重级定义：P0 远程可利用/RCE；P1 需本地前置条件但可突破安全边界；P2 性能/可用性/Fail-Closed 违背；P3 质量与一致性

---

## 0. 摘要

| 级别 | 数量 | 一句话 |
|---|---|---|
| **P0** | 0 | 未发现远程可利用漏洞 |
| **P1** | 1 | Linux 沙箱子进程可经 daemon IPC（AF_UNIX 未封 + 同 uid 即 Owner）开出**无沙箱** shell |
| **P2** | 4 | 沙箱静默降级 / 控制面回执每请求 2×fsync 且落盘完整 reply / 无连接上限 + accept 失败整机自停 / hooks 超时不杀进程 |
| **P3** | 4 | 吊销顺序、Blob 软上限、指纹 Debug 膨胀、索引未覆盖 |

**IPC/协议层加固质量很高**（UDS `0600` + `SO_PEERCRED`、Windows 管道 SDDL 仅当前用户 + `reject_remote_clients`、帧 16 MiB 先于分配拒绝、入站流 64 上限、FS 门面 canonicalize + 根约束、OAuth 回环 Host/state 常量时间校验、配对 160 bit ULID×2 摘要存储）。所有问题集中在**沙箱边界**与**控制面热路径**两处。

---

## 1. P1 — Linux 沙箱可经 daemon IPC 逃逸

### 1.1 链路（三处代码叠加，缺一不可）

| # | 位置 | 事实 |
|---|---|---|
| ① | [`qaqh-sandbox/src/linux.rs:160-177`](../../core/crates/qaqh-sandbox/src/linux.rs#L160-L177) | `NetworkPolicy::Deny` 的 seccomp 规则只拦 `socket(AF_INET / AF_INET6 / AF_PACKET)`，**AF_UNIX 不在列** |
| ① | [`linux.rs:115-122`](../../core/crates/qaqh-sandbox/src/linux.rs#L115-L122) | Landlock 仅 `handle_access(AccessFs::from_write(abi))`，不限制读；且 Landlock 不覆盖 `connect(2)` 到文件系统 unix socket |
| ① | [`lib.rs:369-399`](../../core/crates/qaqh-sandbox/src/lib.rs#L369-L399) | bwrap 后端 `--ro-bind / /` 保留了 `~/.config/qaqh/daemon.sock` 路径，同样可 connect |
| ② | [`v3_server/identity.rs:193-223`](../../core/crates/qaqh-core/src/v3_server/identity.rs#L193-L223) | `ClientCredential::LocalOsUser { user }` 是**客户端自报字符串**，服务端仅与 daemon 用户名比对 |
| ② | [`qaqh-transport/src/unix_ipc.rs:76-87`](../../core/crates/qaqh-transport/src/unix_ipc.rs#L76-L87) | 真正的身份依据是 `peer_cred().uid() == euid`；沙箱子进程与 daemon **同 uid** → 通过 |
| ③ | [`v3_bridge/shell.rs:26-28`](../../core/crates/qaqh-core/src/v3_bridge/shell.rs#L26-L28) | `Shell::Open` 不带 `session_id` 时仅 `require_owner`；`shell` 参数为任意可执行文件路径 |
| ③ | [`v3_bridge/fs.rs:79-85`](../../core/crates/qaqh-core/src/v3_bridge/fs.rs#L79-L85) | `Fs::Write` 同样仅 `require_owner`（但受会话工作区根约束，危害小于 Shell） |

### 1.2 后果

沙箱的声明目标是「工作区写隔离 + 断网」（`SandboxSpec::workspace_write`，[`policy.rs:194-206`](../../core/crates/qaqh-config/src/policy.rs#L194-L206)）。被沙箱约束的 agent 子进程（例如被 prompt injection 诱导执行脚本）只需：

1. 读取 `$HOME`（环境变量原样继承，helper 未 `env_clear`）得到 `~/.config/qaqh/daemon.sock`；
2. 以 `SO_PEERCRED` 同 uid 通过传输层校验；
3. 发送 `ClientHello { credential: LocalOsUser { user: <whoami> } }` → 获得 **Owner** 作用域；
4. `ControlRequest::Shell(Open { session_id: None, shell: "/bin/sh", .. })` → 得到**完全不受 Landlock/seccomp 约束**的交互 shell；或 `Marketplace::Install` / `Mcp::UpsertServer` 持久化代码执行。

写保护与断网保护同时失效，等同于沙箱不存在。

### 1.3 建议（按优先级）

1. **seccomp 默认拒绝 `socket(AF_UNIX)`**（[`linux.rs:161`](../../core/crates/qaqh-sandbox/src/linux.rs#L161) 加入 `libc::AF_UNIX`），与 `NetworkPolicy` 无关、沙箱启用即生效。权衡：会断 ssh-agent / docker CLI / X11，需提供 `SandboxSpec.allow_unix_sockets` 显式放行开关，并在拒绝日志（`classify_denial`）中可观测。
2. **daemon 侧不再把「同 uid」等同「可信 Owner」**：Owner 凭据改为携带仅在非沙箱环境注入的一次性密钥（daemon 启动时写入 `$QAQH_OWNER_TOKEN` 并由客户端环境继承）；沙箱 helper 在 `apply_request` 之前 `env_remove` 该变量。这样沙箱子进程即便能 connect，也只能拿到 `Device` 作用域。
3. 两条都做：① 是即时止血，② 是结构性修复。

---

## 2. P2

### 2.1 Linux 沙箱静默降级（违背 Fail-Closed）

| 位置 | 事实 |
|---|---|
| [`lib.rs:208-215`](../../core/crates/qaqh-sandbox/src/lib.rs#L208-L215) | `Auto` 解析为 Landlock 后，若 `HELPER_ENV` 未配置 → 返回 `backend: SandboxBackend::None`，**无任何日志**，命令以完整用户权限执行 |
| [`lib.rs:341-348`](../../core/crates/qaqh-sandbox/src/lib.rs#L341-L348) | PTY 路径同样逻辑，同样静默 |
| [`capability.rs:144-151`](../../core/crates/qaqh-sandbox/src/capability.rs#L144-L151) → [`lib.rs:180-182`](../../core/crates/qaqh-sandbox/src/lib.rs#L180-L182) | Landlock 不可用 → `ProcessHardening`，仅 `warn_spec_unenforced` 一次后照常执行 |
| [`linux.rs:115-122`](../../core/crates/qaqh-sandbox/src/linux.rs#L115-L122) | 只限制写，**不限读**：沙箱内可读 `secrets.toml`（Linux 上为[明文](../../core/crates/qaqh-config/src/secrets.rs#L472-L480)，仅 `0600`）、`qaqh.db`（会话转录、回执）、日志；`NetworkPolicy::Allow` 时可直接外泄 |

**建议**：`HELPER_ENV` 缺失必须 `Err`（与显式指定 Landlock 时的行为一致），不得静默回退；`ProcessHardening` 回退应在 `Health` 响应与 UI 显式暴露「沙箱未生效」；评估 Landlock 增加 `AccessFs::from_read` 并对 `data_dir` 做拒读例外。

### 2.2 控制面幂等回执把每个 ControlCall 变成 2 次 fsync 事务，并落盘完整 reply

热路径：[`v3_server/connection.rs:392-518`](../../core/crates/qaqh-core/src/v3_server/connection.rs#L392-L518) `execute()` 对**所有**控制请求执行：

| 步骤 | 代码 | 成本 |
|---|---|---|
| 指纹 | [`connection.rs:520-522`](../../core/crates/qaqh-core/src/v3_server/connection.rs#L520-L522) `format!("{request:?}")` | `Bytes` 的 Debug 逐字节十进制（≈4× 膨胀）再 SHA-256 |
| lookup | [`v3_bridge/receipts.rs:12-58`](../../core/crates/qaqh-core/src/v3_bridge/receipts.rs#L12-L58) | `spawn_blocking` + 全局 `Mutex<PendingCommandStore>` + SQLite 读 |
| reserve | [`receipts.rs:60-91`](../../core/crates/qaqh-core/src/v3_bridge/receipts.rs#L60-L91) → [`pending_store.rs:179-221`](../../core/crates/qaqh-core/src/ringing_state/pending_store.rs#L179-L221) | 事务：SELECT + DELETE + UPSERT + `delete_expired` + `prune_oldest_over` + COMMIT |
| persist | [`receipts.rs:93-133`](../../core/crates/qaqh-core/src/v3_bridge/receipts.rs#L93-L133) | `serde_json::to_value(&reply)` 全量序列化 → UPDATE + COMMIT |

- DB 为 WAL + `synchronous=FULL`（[`db/mod.rs:251-258`](../../core/crates/qaqh-session/src/db/mod.rs#L251-L258)）→ **每个请求两次 fsync**。
- 桌面端[每个按键一条](../../desktop/crates/qaqh-gpui-shell/src/shell_panel.rs#L56-L59) `Shell::Write`（无批量合并，且走 `unbounded_send`）→ 10 键/秒 = 20 次 fsync 事务/秒 + 20 次 Debug 格式化。
- `prune_oldest_over`（[`db/receipts.rs:100-108`](../../core/crates/qaqh-session/src/db/receipts.rs#L100-L108)）`ORDER BY accepted_at_ms` 无法命中 `(client_session_id, accepted_at_ms)` 复合索引（[`schema.rs:267`](../../core/crates/qaqh-session/src/db/schema.rs#L267)）→ 每次全表排序（≤4096 行）。
- **`Fs::ReadRange` 的完整文件字节也走 persist**：`FsResponse::Bytes` 的 serde 实现为 JSON 数字数组，读 1 MiB 文件 ≈ 向 `qaqh.db` 写 4 MiB JSON；回执上限 4096 条 × 16 MiB × 4 ≈ 理论 256 GiB（TTL 300 s 内）。

**建议**：
1. 为 `ControlRequest` 增加「是否需要持久回执」分类：`Shell::Write/Resize`、`Fs::ReadRange/Stat/List`、`Session::Attach` 等流式/只读请求只走内存 `ReceiptTable`，不落盘。
2. 落盘回执只存 `(fingerprint, reply_len, reply_sha256)` 摘要而非完整 reply；重放时从事件总线回放。
3. 补 `CREATE INDEX ... ON command_receipts(accepted_at_ms)`。
4. `request_fingerprint` 改为对 postcard 序列化字节做哈希，避免 Debug 膨胀。

### 2.3 无连接数上限 + accept 失败整机自停

| 位置 | 事实 |
|---|---|
| [`v3_server/state.rs:70`](../../core/crates/qaqh-core/src/v3_server/state.rs#L70) | `peers` 仅为健康计数（`Health.peers`），**无上限** |
| [`connection.rs:92-114`](../../core/crates/qaqh-core/src/v3_server/connection.rs#L92-L114) | 每条连接 1 个 yamux driver + 1 个订阅 `push_bus` 的 `blob_pump` + 每 bi-stream 一个 task |
| [`server.rs:49-59`](../../core/crates/qaqh-core/src/server.rs#L49-L59) | `listener.accept()` 任何 `Err`（EMFILE/ENFILE、`peer_cred` 失败）→ retire endpoint + `send_replace(true)` → **整个 daemon 停机** |

本地客户端重连风暴或 fd 泄漏即可触发：所有 TUI/桌面端同时断流，运行中的 exec 会话进入「断联不杀进程」路径。

**建议**：加 `MAX_PEERS`（如 64），超限 drop 新连接并计数暴露；accept 错误区分瞬时（EMFILE → 退避继续）与致命（socket 消失 → 停机）。

### 2.4 Hooks runner：超时不杀子进程、输出无界、每调用新建 HTTP 客户端

| 位置 | 事实 |
|---|---|
| [`hooks/runner.rs:116-136`](../../core/crates/qaqh-config/src/hooks/runner.rs#L116-L136) | `timeout` 到期仅 drop `wait_with_output` future；整个 `core/` **零处 `kill_on_drop`**，子进程继续运行（`sleep infinity` 的 hook 永不退出） |
| [`runner.rs:117,123`](../../core/crates/qaqh-config/src/hooks/runner.rs#L117-L123) | `wait_with_output` 把 stdout/stderr 全部收进内存后才 `clip_output`；`MAX_OUTPUT_SIZE` 是事后裁剪，不防 OOM |
| [`runner.rs:145`](../../core/crates/qaqh-config/src/hooks/runner.rs#L145) | 每次 HTTP hook 新建 `reqwest::Client`（含 TLS 连接器） |
| [`runner.rs:178-202`](../../core/crates/qaqh-config/src/hooks/runner.rs#L178-L202) | 含空格即 `sh -c`；不含空格则 `source_dir.join(command)`，裸命令名（如 `pre-commit`）会被误解为相对路径 |

**建议**：`Command::kill_on_drop(true)` + 超时后显式 `kill().await` 并等待回收；用 `take(MAX_OUTPUT_SIZE + 1)` 有界读取；HTTP 客户端进程级复用。

---

## 3. P3

| # | 位置 | 问题 | 建议 |
|---|---|---|---|
| 1 | [`config_account.rs:563-590`](../../core/crates/qaqh-core/src/v3_bridge/config_account.rs#L563-L590) | `RevokeDevice` 先删 DB 再查内存表；内存表缺行时返回 `Internal`，但 DB 已删、**活连接未被吊销** | 先 `revoke_device_with_key` + 断连，再删库 |
| 2 | [`blob_store.rs:10,42-49`](../../core/crates/qaqh-core/src/v3_server/blob_store.rs#L42-L49) | 上传上限 64 MiB > 存储上限 16 MiB；`put` 驱逐空后仍插入，上限是软的 | 大于上限的 blob 拒绝或单独处理 |
| 3 | [`streams.rs:426-437`](../../core/crates/qaqh-core/src/v3_server/streams.rs#L426-L437) | 对同一缓冲算两次 SHA-256（`receive_upload` + `put`） | `put_with_digest` |
| 4 | [`v3_bridge/shell.rs:19-44`](../../core/crates/qaqh-core/src/v3_bridge/shell.rs#L19-L44) | 已配对设备可指定任意 `shell` 可执行文件（与「能向 shell 打字」等价，属设计内） | 协议文档明示信任模型 |

---

## 4. 已验证为健壮的面（无需改动）

- **传输层**：[`frame.rs:119-130`](../../core/crates/qaqh-protocol/src/frame.rs#L119-L130) 帧声明超限在分配前拒绝；[`framing.rs:109-153`](../../core/crates/qaqh-transport/src/framing.rs#L109-L153) 半帧截断不伪装成 EOF；[`yamux_backend.rs`](../../core/crates/qaqh-transport/src/yamux_backend.rs) 入站活流上限按 Drop 精确回收；[`mux.rs:84-98`](../../core/crates/qaqh-transport/src/mux.rs#L84-L98) 16 MiB 接收窗硬上界。
- **IPC 权限**：[`unix_ipc.rs:63-87`](../../core/crates/qaqh-transport/src/unix_ipc.rs#L63-L87) socket `0600` + 父目录 `0700` + `SO_PEERCRED`；[`windows_ipc.rs:134-141,203-208`](../../core/crates/qaqh-transport/src/windows_ipc.rs#L134-L141) SDDL `D:P(A;;GA;;;<sid>)` + `reject_remote_clients`。
- **授权门禁**：管理面（Config/Account/Pairing/Marketplace/Mcp/Workspace/System::Stop）全部 `require_owner`；shell 写/缩放/关闭校验 owner + 会话访问（[`shell.rs:111-131`](../../core/crates/qaqh-core/src/v3_bridge/shell.rs#L111-L131)）。
- **FS 门面**：[`fs.rs:159-279`](../../core/crates/qaqh-core/src/v3_bridge/fs.rs#L159-L279) 仅相对路径 + `canonicalize` + `path_is_within` + 破损符号链接拒绝 + 自管理路径保护。
- **OAuth 回环**：[`oauth/loopback.rs:64-71,149-187`](../../core/crates/qaqh-auth/src/oauth/loopback.rs#L149-L187) 仅绑 `127.0.0.1`、Host 校验、单值 state + 常量时间比较。
- **配对**：[`device_registry.rs:79-93`](../../core/crates/qaqh-core/src/ringing_state/device_registry.rs#L79-L93) 两个 ULID（160 bit 随机）拼接、仅存 SHA-256 摘要；[`pairing.rs:67-84`](../../core/crates/qaqh-core/src/ringing_state/pairing.rs#L67-L84) 一次性消费 + TTL；`Redeem` 仅 Owner 可执行。
- **事件与输出预算**：[`bus.rs:13-15,98-108`](../../core/crates/qaqh-core/src/v3_server/bus.rs#L98-L108) ring 4096 / 队列 1024，lag 即驱逐；[`exec_session/capture.rs:5-9`](../../core/crates/qaqh-tools/src/process/exec_session/capture.rs#L5-L9) 1 MiB 转录 / 16 KiB 预览；[`manager.rs:21-22`](../../core/crates/qaqh-tools/src/process/exec_session/manager.rs#L21-L22) 每会话 8 / 全局 32 exec 上限。
- **Secrets**：Windows 走 DPAPI（`CryptProtectData`），文件 `0600`。

---

## 5. 未验范围（如实声明）

- **Windows 沙箱**（`qaqh-sandbox/src/win/*`：ACL / AppContainer / ProjFS / token）未深入审计。
- `qaqh-tools`（43k 行）、`qaqh-engine`、`qaqh-mcp` 子进程生命周期只做关键常量与 ripgrep 抽查，未逐行阅读。
- `mesh/`（远端 QUIC，`27.0.0` 路线）与 `IrohEndpoint` 凭据当前在 [identity.rs:245-249](../../core/crates/qaqh-core/src/v3_server/identity.rs#L245-L249) 被硬拒，本次未审计其未来实现。
- **全部结论基于静态阅读**。P1 逃逸链路的三段代码均已逐行确认，但未实际构造 PoC 复现；建议按宪法第 12 条补红→绿反证测试后再修。
