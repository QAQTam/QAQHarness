# QAQHarness `v4.8`（`P3-6`）执行方案：物理立斩 RingingV2 旧栈 + 纯 V3 单栈收口

> **基线**：`qaqh-backend` `main` @ `v4.7.100`（含 [ADR-0048](../adr/0048-permanently-abolish-session-driver-seat.md) 永久废除全会话驱动权）· `../qaqh-gpui` `main`（含 `outbox` 事件流确认收口修复）  
> **目标分支 / Worktree**：`../qaqh-wt-v4.8-demolish-v2` · `refactor/v4.8-demolish-ringing-v2`  
> **最高约束**：《项目宪法 v2》第 1–17 条 · [MUST.md](./MUST.md) · [ADR-0047](../adr/0047-audit-and-journal-consolidation.md)（`已采纳 · 未实施`，本切片落账转为已实施）· [ADR-0048](../adr/0048-permanently-abolish-session-driver-seat.md)（`永久废除（永不翻案）`）  
> **定位**：12 月前三天清场第一刀（Day 1）——在 `v4.9` 工具 Trait 化与 `v4.10` `SessionLoop` 解耦之前，先把所有 V1/V2 HTTP/WS/SSE 外皮与 `daemon.json` 物理清零，彻底斩断 `qaqh-client` 的旧 V2/TLS/HTTP 依赖链，并修补本地发现自愈与 V3 实测尾部缺陷，使 `qaqh-daemon` 与消费端成为纯粹轻量的 RingingV3 单栈。

---

## 一、明确范围边界（做与不做）

- **本切片必做**：
  1. 整目录物理删除 V2 HTTP/SSE/WS 服务端、V2 客户端、V2 契约导出器与相关测试夹具；
  2. 将 `qaqh-daemon` 的 `run`/`server`/`status`/`stop`/`todo` 全部收敛到 `RingingV3` 本地 IPC 与 `daemon.endpoint`（彻底移除 `daemon.json`）；
  3. 迁移 `qaqh-acp` 到 `V3Client::connect_local`（或剥离其 `qaqh-client` V2 依赖），使主工作区不残存 V2 消费端；
  4. 将尚待 `27.0.0` 再做正式联调的移动端 FFI Crate（`crates/qaqh-ffi`、`crates/qaqh-harmony-napi`）移入根 `Cargo.toml` 的 `exclude` 列表（保留源码，不陪葬构建）；
  5. **修补 `V3Client::connect_local` 陈旧 `daemon.endpoint` 死锁自愈**：利用 `daemon.lock` OS 咨询锁判活，避免旧 daemon 崩溃残留的陈旧 `daemon.endpoint`（`FingerprintMismatch`/`RevMismatch`/`BuildIdMismatch`）卡死新版 `qaqh-gpui` 自启；
  6. **彻底切断 `qaqh-client` 对 V2 契约与 HTTP/TLS 栈的依赖**（移除 `qaqh-ringing`、`qaqh-ringing-contract`、`qaqh-types`、`reqwest`、`rustls`），为 `../qaqh-gpui` 直接减掉 `aws-lc-sys` / `cmake` / `hyper` / `rustls` 等 30+ 传递依赖；
  7. 落完 [ADR-0047](../adr/0047-audit-and-journal-consolidation.md) 的台账标注与单写者注释；清理 `v3_server/` 既有 5 处死代码告警；更新 `.github/workflows/{v3-ci.yml,release.yml}` 门禁。
- **本切片不做（留待 `v4.9` / `v4.10`）**：
  - 不顺手删 `qaqh-ringing-contract` 的内部 `TimelineEntry` / `SessionEvent` / `ToolResult` 引用（它们仍被 `SessionLoop`、`SessionOwner`、`v3_bridge/projection` 使用，分别在 `v4.9` 与 `v4.10` 物理清零）；
  - 不改 `session_loop.rs`、`TypedTool::run` 与 SQLite `timeline_blocks` 结构；
  - 不开启移动端或远端 `iroh` 联调（留 `27.0.0`）。

---

## 二、物理删除清单（`git rm -rf`）

1. **服务端 V2 HTTP/SSE/WS 与 TLS 壳**：
   - `crates/qaqh-daemon/src/axum_server.rs` 及 `crates/qaqh-daemon/src/axum_server/` 全目录；
   - `crates/qaqh-daemon/src/tls.rs`（原 LAN HTTP+TLS 监听器产物；远端加密传输在 `27.0.0` 走 `iroh`/QUIC）；
   - `crates/qaqh-runtime/src/ringing/service_methods.rs` 中仅服务于 V2 `/ringing/v2/service/*` 文本分发的残留及对应 `qaqh-client` 对账测试。
2. **协议外皮 & 契约导出器**：
   - `crates/qaqh-ringing/src/v2/` 全目录；
   - `tools/qaqh-contract-export/` 全目录（及 `Cargo.toml` `members` 中对应条目）。
3. **客户端 V2 传输实现**：
   - `crates/qaqh-client/src/{client.rs,v2.rs,v2_stream.rs,sse_decoder.rs,shell_stream.rs,endpoint.rs,projection.rs,service.rs,service_types.rs,session.rs,tls_pin.rs,types.rs}`；
   - `crates/qaqh-client/tests/{lease_renew_timeout.rs,v2_public_api.rs}` 与 `crates/qaqh-client/examples/shell_stream_e2e.rs`；
   - 保留 `crates/qaqh-client/src/{lib.rs,discovery.rs,error.rs,remote_path.rs,v3/}`（剥离 `discovery.rs` 中的 `daemon.json` / `DaemonDiscovery` 读写逻辑，仅保留 `data_dir`、`daemon_executable`、`spawn_daemon_process` 与全局 Tokio runtime 句柄）。

---

## 三、接线改造明细

1. **`Cargo.toml`（根工作区与涉及 crate）**：
   - 根 `Cargo.toml`：`members` 移除 `tools/qaqh-contract-export`，将 `crates/qaqh-ffi` 与 `crates/qaqh-harmony-napi` 移入 `exclude`（注明：`27.0.0` 开启 Mobile 纯 V3 联调时移回）；`version` 推进为 `4.8.0`。
   - `crates/qaqh-daemon/Cargo.toml`：移除 `axum`、`tower`、`tower-http`、`rustls`、`tokio-rustls`、`rustls-pemfile`、`rcgen`、`tokio-stream`；`[dev-dependencies]` 移除 `http-body-util`、`tokio-tungstenite` 并去掉 `qaqh-client` 的 `features = ["shell-stream"]`；因 `main.rs` 的 `status`/`stop`/`todo` 改调 `V3Client::connect_local`，`qaqh-client` 保留在 `[dependencies]`。
   - `crates/qaqh-client/Cargo.toml`：移除 `qaqh-ringing`、`qaqh-ringing-contract`、`qaqh-types`、`reqwest`、`serde`、`serde_json`、`base64`、`tokio-tungstenite`、`shell-stream` feature 及只为 V2 HTTP/TLS 服务的 `rustls`（`[target.*]` 整段）与 `[dev-dependencies] rcgen`；将 `discovery.rs` 依赖的 `data_dir` / `find_on_path` 迁为纯 `std`（或收口在 `qaqh-client` 内部，约 20 行），使 `qaqh-client` 成为只依赖 `qaqh-core-vocab` / `qaqh-ringing-v3` / `qaqh-v3-transport` 的极薄客户端，同步为 `../qaqh-gpui` 卸掉 30+ 传递依赖。
   - `crates/qaqh-acp/Cargo.toml`：移除 `qaqh-ringing`，按需补入 `qaqh-ringing-v3` 与 `qaqh-core-vocab`。
2. **`crates/qaqh-daemon/src/{server.rs,main.rs}`**：
   - `server.rs`：删除 TCP/TLS `TcpListener`、`DaemonDiscovery`、`write_discovery`（`daemon.json`）、`axum::serve`、`AppState`、HTTP `shutdown` 等待分支；保留 `acquire_single_instance`、后台周期清理任务（idle unload / goal / handoff / idle shells）及 `RingingV3` 本地 IPC 监听循环（绑定前清理遗留 socket，退出时清理 `daemon.endpoint` 与 `.sock`）。
   - `main.rs`：`status()` 改走 `V3Client::connect_local(..., None, &channel, "qaqh-cli-status", false)` + `SystemRequest::Health`；`stop()` 改走 `V3Client::connect_local` + `SystemRequest::Stop { graceful: true }`；`todo_cli()` 改走 `V3Client::connect_local` + `SessionRequest::{List, GetTodos}`。
3. **`crates/qaqh-client/src/v3/mod.rs` & `discovery.rs`（陈旧 `daemon.endpoint` 自愈优化）**：
   - `discovery.rs` 仅保留 `data_dir`、`daemon_executable`、`spawn_daemon_process`、全局 Tokio runtime 句柄，并新增基于 OS 锁 `daemon.lock`（`OpenOptions` + `File::try_lock`）的 `daemon_lock_held(data_root) -> bool` 探测（只读或试锁即放，进程死亡时内核已自动释放 `flock`/`LockFileEx`，零假阳性）；
   - `V3Client::connect_local` 当 `resolve_daemon_endpoint` 拒绝（`Unreadable` / `Undecodable` / `FingerprintMismatch` / `RevMismatch` / `ChannelRejected` / `BuildIdMismatch`）且 `launch_if_missing == true` 时：若 `!daemon_lock_held(data_root)`（确认旧 daemon 已死、磁盘仅剩崩溃残留），主动清理陈旧 `daemon.endpoint` / `daemon.sock` 并拉起当前 `qaqh-daemon`；仅在确实检测到活 daemon 持有 `daemon.lock` 时才 Fail-Closed 拒连并提示重启旧进程。
4. **`crates/qaqh-acp/src/lib.rs`**：
   - 将 V2 `Client` / `RingingV2CommandAck` / `contract_events` 替换为 `V3Client::connect_local` + `qaqh-ringing-v3` 强类型事件与命令。
5. **V3 尾部清理与跨仓连带优化**：
   - 清理 `crates/qaqh-daemon/src/v3_server/` 当前 5 处编译器死代码告警（`bus::coalesced_away`、`identity::{client_kind, scope}`、`session_runtime::title`、`shell_table::gap`，仅保留确属测试/生产所需的项）；
   - 排查或收敛 `guard_02_backpressure_isolation_with_quantified_latency_iroh` 在 debug 模式 8 GiB 宿主机下 PTY P99 偶发突破 `16.6ms`（实测 `22.274ms`）的抖动（如确认是否放宽 debug profile 采样窗口或隔离运行）；
   - （姊妹仓 `../qaqh-gpui` 可顺手并入的小修）：将 `qaqh-gpui-wire/src/bridge.rs` 中被忽略的 `_client_instance_id` 接入 `V3Client::connect_local` 实例标识，取代临时 `qaqh-gpui-{pid}-{gen}`。
6. **`ADR-0047` 收尾落账**（`已采纳 · 未实施` → `已实施`）：
   - 在 `crates/qaqh-file-tools/src/journal.rs` 与 `crates/qaqh-workspace/src/audit/mod.rs` 锁定义处补注“显式单写者是设计而非遗留（见 ADR-0047）”；
   - 在 [LOCK_AUDIT_REPORT.md](./LOCK_AUDIT_REPORT.md) `L-13`/`L-14` 行标注 `已定案，见 ADR-0047`；将 [ADR-0047](../adr/0047-audit-and-journal-consolidation.md) 状态更新为 `已实施`。
7. **CI 门禁同步（`.github/workflows/`）**：
   - 删除 `release.yml` 中 `qaqh-contract-export` 步骤，以及任何 `nightly` 预置；
   - 在 `v3-ci.yml` 中把 V2 字面扫描升级为**全 `crates/` 硬红线**：`axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream` 必须全局 0 命中。

---

## 四、硬验收门禁（全部实测通过方可合并 `main`）

1. **V2 物理清零扫描**（与 `.github/workflows/v3-ci.yml` 口径一致：排除留待 `27.0.0` 回归的移动端 FFI crate；`.github/` 自身包含门禁正则字面量，不纳入扫描）：
   ```bash
   ! rg -n 'axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export' \
     crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
   ```
2. **精准编译与测试（`-j2`）**：
   - `cargo check -j2 --workspace --all-targets`（全工作区 0 错，确认无遗漏引用方）；
   - `cargo test -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-v3-transport -p qaqh-client -p qaqh-acp`；
   - `cargo test -j2 -p qaqh-daemon --bin qaqh-daemon v3_server -- --test-threads=1`；
   - `cargo test -j2 -p qaqh-daemon --bin qaqh-daemon v3_bridge -- --test-threads=1`。
3. **自愈与跨仓 CLI + GPUI 连通性闭环**：
   - `connect_local` 红→绿反证：写入过期指纹的 `daemon.endpoint` 且 `daemon.lock` 未被持有时，`connect_local(..., launch_if_missing=true)` 自动清陈旧文件并拉起新 daemon 成功握手；若确有活进程持锁且指纹不匹配，仍 Fail-Closed 拒绝；
   - `qaqh-client` 依赖门禁：`cargo tree -p qaqh-client -e normal -i qaqh-ringing-contract -i qaqh-types -i reqwest -i rustls` 必须全部为空；
   - 隔离 `QAQH_DATA_DIR` 下依次执行 `qaqh-daemon run` → `qaqh-daemon status` → `qaqh-gpui --probe` → `qaqh-daemon stop`，全部通过且退出后无残留 `daemon.endpoint` / `.sock` / `daemon.json`。

---

## 五、结项验证与 Review 收口回写（2026-11-28）

- **V2 栈与 `DaemonDiscovery` 清剿**：除 §二清单外，同步物理删除遗留 `crates/qaqh-types/src/discovery.rs` 与 `daemon_discovery_path()`，`qaqh-permission` 自管理路径保护同步更新为 `daemon.endpoint` / `daemon.sock` / `daemon.lock`。
- **Review 修复收口**：
  - `qaqh-acp`：`attach_session` 改由 `GetSessionSnapshot.seq` 续订避免 >4096 帧后 `CursorGap` 永久失败；`PromptBlocked` 过滤历史回放（`seq > attach_seq`）；断联自动驱逐缓存 `V3Client` 并清理 `session.tools`；补齐 3 条反证测试。
  - `qaqh-client`：`daemon_lock_held` 对非 `ErrorKind::NotFound` 的打开错误按 Fail-Closed 返回 `true`，并补单测。
  - 清零 `sbx-win` / `qaqh-gate` / `qaqh-session` Manifest 告警，同步关闭 [ADR-0047](../adr/0047-audit-and-journal-consolidation.md) 口径。
- **`guard_02_..._iroh` 实测**：在 `--test-threads=1` 隔离运行下，`v3_server` 45/45（含 `guard_02_backpressure_isolation_with_quantified_latency_iroh`）实测通过；`v3_bridge` 19/19 通过。
- **未验范围（诚实登记）**：Windows Named Pipe 与 `LockFileEx` 自愈路径未在本 Linux 宿主机实测，留待 Windows 环境 / CI 核验；`qaqh-ffi` / `qaqh-harmony-napi` 仍保留源码并在根 `Cargo.toml` `exclude`，留待 `27.0.0` 回归。
