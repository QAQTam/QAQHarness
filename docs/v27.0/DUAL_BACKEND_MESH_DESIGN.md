# QAQHarness v27 双后端互联（手机后端 ↔ 电脑后端）架构设计

## 1. 背景与目标

v27 移动端已完成“进程内完整无头 Rust 内核（`MobileHost`）”落地：手机不再只是电脑的远程遥控器，而是独立持有 SQLite 会话存储、LLM 直连与流式渲染的原生 Agent 节点。

双后端互联（Dual-Backend Mesh）的目标是让**手机无头后端**与**电脑全功能后端**以对等 RingingV3 节点互联，实现：
1. **Ed25519 节点身份与双向配对**：复现 `v3_server` 已验证的 `iroh`（QUIC + `tls-aws-lc-rs` + `RINGING_V3_ALPN`）能力，无需公网固定 IP 或中心化消息转发服务器。
2. **移动网络无感漫游重探**：Android 侧通过 `ConnectivityManager.NetworkCallback` 监听 Wi-Fi / 5G 切换与链路属性变化，经 UniFFI `MobileHost.notify_network_changed()` 触发 `MeshCoordinator` 重探信号（Phase 2 直连 `iroh::Endpoint::network_change()`），500ms 内完成 QUIC 路径迁移。
3. **跨端工具委派（`RemoteToolExecutor`）**：手机端裁剪了 `local-exec` / `qaqh-sandbox` / `qaqh-gitx` / `qaqh-mcp`。通过实现 `qaqh_engine::ports::ToolExecutor` 装饰器，手机端模型发起的桌面专属工具调用可透明路由至已配对电脑后端执行，其余移动端本地工具零开销留在手机本机执行。

---

## 2. 节点身份与配对协议

- **持久化身份**：每端在 `data_root/mesh_node.key` 持久化 32 字节 Ed25519 私钥，派生 `node_id`（Base32/Hex 公钥指纹）。
- **配对票据（`PeerTicket`）**：电脑端生成一次性配对 URI（沿用 Android 端 `PairingScreen` 扫码）：
  ```
  qaqh-peer://v1?node_id=<ed25519_id>&name=<label>&token=<one_time_token>&relay=<relay_url>&addr=<ip:port>
  ```
- **双向准入**：握手阶段携带 `token` 完成首次互信并落库 `paired_peers` 表；后续重连仅校验证书公钥 `node_id` 在白名单内，无需重复扫码。

---

## 3. 网络切换重探（Android ↔ Rust）

```
Android OS (Wi-Fi <-> 5G / LinkProperties)
  └─ NetworkMonitor (ConnectivityManager.NetworkCallback, 400ms 防抖)
       └─ ConnectionService -> CoreClient.notifyNetworkChanged()
            └─ MobileHost::notify_network_changed()
                 └─ CoreRuntime::mesh().notify_network_changed()
                      └─ watch::Sender<u64> generation++
                           └─ [Phase 2] iroh::Endpoint::network_change() + 重连退避重置
```

---

## 4. 跨端工具委派（`RemoteToolExecutor`）

`RemoteToolExecutor<L, T>` 包装本地 `ToolExecutor` `L` 与远端传输 `RemoteToolTransport` `T`：

1. **路由判定（`RemoteToolRouter`）**：
   - 默认远端委派集合：`exec`、`local-exec`、`bash`、`shell`、`gitx_*`、`mcp__*` 以及已配对电脑在能力清单中声明的自定义工具名。
   - 移动端本地集合：`todo_*`、`web_fetch`、`memory_*`、`ask_user` 等保留本地执行。
2. **批内拆分与保序合并**：
   - 单个 `ToolBatch` 可能同时包含本地工具与远端工具。
   - `RemoteToolExecutor` 按索引拆分批次：本地子集交 `L::execute_batch`，远端项经 `T::invoke_remote` 并发委派，最后按原始 `uses` 顺序合并 `SettledToolOutcome` 与 `model_messages`。
3. **离线降级与取消传播**：
   - 电脑未配对或离线时，`OfflineRemoteTransport` 返回结构化失败文本（提示用户连接/唤醒电脑节点），不 panic、不阻塞本地工具。
   - `ToolBatch.cancel` 取消信号透传至远端 RPC，支持手机端随时中断电脑侧长耗时命令。

---

## 5. 分阶段落地计划

- **第一阶段（本次落地）**：
  - `qaqharness-core::mesh` 模块：`PeerTicket` URI 编解码、`MeshCoordinator` 网络切换代数通道、`RemoteToolRouter` 与 `RemoteToolExecutor`（实现 `qaqh_engine::ports::ToolExecutor`）。
  - `qaqh-ffi` 暴露 `MobileHost::notify_network_changed()`。
  - Android 端落地 `NetworkMonitor`（`ConnectivityManager.NetworkCallback` + 防抖）并接入 `ConnectionService` 生命周期。
- **第二阶段**：
  - 将 `iroh` 从 `dev-dependencies` 提升为可选 `p2p-mesh` feature，复用 `v3_server/iroh_loopback.rs` 的 `IrohTransport`，打通真实双向 QUIC 建链与 `Endpoint::network_change()`。
  - 在 `qaqh-protocol` 新增 `ToolDelegationRequest / ToolDelegationResponse` 控制帧并在电脑端注册处理门面。
- **第三阶段**：
  - Android `PairingScreen` 支持识别 `qaqh-peer://v1` 扫码配对，`SettingsScreen` 展示已配对电脑在线状态、RTT 与一键重探/解绑。
