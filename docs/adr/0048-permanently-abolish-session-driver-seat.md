# ADR-0048 永久废除全会话驱动权（Driver Seat）与排他输入门禁（永不翻案）

状态: `已采纳 · 已实施 · 永久废除（永不翻案）` · 2026-11-28 · 决策人：仓库所有者

> **红线声明（永不翻案）**：任何代际的 Ringing 协议（V3 及后续任何演进版本）**永久禁止**以“全会话驱动权（`driver` / `SwitchDriver` / `DriverChanged` / `is_driver`）”的名义限制合法已授权客户端向会话投递用户输入（`SendPrompt`）。**本决议列为不可逆架构定案，严禁在任何后续 ADR 或迭代中以“多端协同”“防止并发撞车”“席位交接”等理由重提或变相恢复。**

---

## 一、历史与事故事实（已核实证据）

1. **V2 初代引入与首次废除（2026-09-24 → 2026-10-26）**：
   - `5bee8a9c`（2026-09-24）与 `ef4be330` 曾在 RingingV2 引入全会话 `driver` 席位（`driver_store.rs`、`driver/claim`、`driver_gated`、`FactPayload::DriverChanged`）。
   - `2026-10-23` 审查（`b94bb75e^:docs/analysis-multi-client-communication-2026-10-23.md` §1）已实证指出：**“全会话 driver 席位把多个可写客户端变成一个可写客户端”**，打开一个会话就可能独占写权，导致其他正常客户端/窗口全部变成只读或被拒。
   - `b94bb75e` / `4c45a012` / `3f20fdd2`（2026-10-26）分三批**彻底废除**了 V2 全会话 `driver` 席位，改为**由服务端按会话串行受理（actor 队列天然串行 + 回合态并发防护）**，同时将连接/租约与稳定身份解耦，允许同一账号或已授权设备多窗口自由读写。
2. **RingingV3 期间的无意回退与真机阻断（2026-11-26 → 2026-11-28）**：
   - `31a1e621`（2026-11-25）初始版 `ADR-0042` 并未设计全会话驱动权门禁；但在 `ebab659d`（`ADR-0042 r2`）与 `6fea7545`（`ADR-0042 r4`）中，设计多端联动时未回查 `b94bb75e` 历史定案，重新加入了 `SessionRequest::SwitchDriver`、`SessionEvent::DriverChanged` 及「非 Driver 端发 `SendPrompt` 当场 `PermissionDenied` 拒绝」，随后落入 `5f4fc373`（`P3-3`）、`e4111b27`（`P3-4`）与 `6ea38b4f`（`P3-5d` `v3_bridge`）。
   - `2026-11-28` `qaqh-gpui` 切入 V3 实测时即刻爆发阻断：前端直接打开 `SessionEvents` 流并发送消息时，被 `v3_bridge/session.rs` 的 `is_driver` 检查当场拒绝（`服务端拒绝：PermissionDenied 只有当前驱动端可以投递用户输入`），用户完全无法在桌面端发消息。

---

## 二、为什么必须永久废除（永不翻案的四条铁律）

1. **底盘已经原生具备队列化与并发裁决能力，全会话排他锁纯属冗余重复造轮子**：
   - 生产引擎 `SessionLoop::send_input`（`crates/qaqh-agent-runtime/src/session_loop.rs`）早已实现确定性单会话竞争受理：空闲时直接开回合；活动回合中收到 `Steer`/`Interject` 时合并入当前回合，其余输入进入 `VecDeque` (`queue`) 串行排队执行。
   - 骨架运行时 `SessionRuntime::try_begin_turn` 亦已具备原子占坑（并发冲突显式返回 `Conflict`）。服务端单点队列本身就是正确的并发真相源，无需再套一层客户端“抢席位”。
2. **多端协同的本质是“共享视图 + 队列串行”，不是“单写者令牌”**：
   - 只要通过了 `ConnectionIdentity`（`Owner` 或已授权且未吊销的 `Device`）鉴权，用户的桌面窗口、第二窗口与已配对移动端本就都应具备投递输入的权利。
   - 当两端同时看同一个会话、各自发消息时，由服务端事件总线（`SessionEvents` 单点定序 `seq`）向所有订阅端广播同一顺序的时间线即可；把另一端挡在门外只会制造无意义的权限报错。
3. **直接违背 Ringing 创世初心（宪法 #5）**：
   - 全会话 `driver` 席位强迫所有客户端维护 `driver_client_instance_id`、`driver_ordinal`、`Attach` 抢占时机、断线释放竞态与 `SwitchDriver` 交接 UI——只要任何一步漏调或状态不同步，用户就会被锁死在输入框外，属于典型的“用协议折磨前端与用户”。
4. **互斥锁只应绑定真正物理互斥的局部资源**：
   - 只有在极端物理互斥资源（例如**确有需要时的单条交互式 PTY 终端输入流**）上才可讨论局部控制权/fence；**绝不允许**把互斥范围扩大到整个会话或 `SendPrompt` 对话投递。

---

## 三、决策与物理清剿清单（已于同窗口全量落实）

1. **`qaqh-ringing-v3` 契约永久删除**：
   - 移除 `SessionRequest::SwitchDriver`、`SessionSnapshot::{driver_client_instance_id, driver_ordinal}`、`SessionEvent::DriverChanged`。
   - 仅保留 `SessionRequest::Attach` 作为控制面订阅/projector 预热与 `blob_pump` 附着范围登记入口，**不再承担任何驱动权/写权限门槛**。
2. **服务端（`v3_server` + `v3_bridge`）永久删除**：
   - 移除 `DriverKey`、`ConnectionIdentity::driver_key()`、`SessionRuntime::{driver, driver_ordinal, is_driver, claim_driver_if_vacant_and_emit, switch_driver_and_emit, release_driver, driver_changed, metrics.driver_switches}`。
   - 移除 `v3_bridge/session.rs` 与 `v3_server/facade/session.rs` 中 `SendPrompt` 的 `is_driver` 门禁及 `SwitchDriver` 分支。
   - 重写不变量守卫⑤（`guard_05_multi_device_concurrent_access_and_revocation_*`）：改为验证**主设备与已授权配对设备均无需夺席即可直接投递 `SendPrompt`、两端按完全一致 `seq` 收到全部回合结果、设备吊销 2s 内踢流并清权限**。
3. **消费端（`../qaqh-gpui`）同步删除**：
   - 移除 `qaqh-gpui-session` 中 `SessionStore::{driver_client_instance_id, driver_ordinal}` 与 `reducer.rs` 的 `DriverChanged` 处理分支。
4. **文档锁定**：
   - 修订 `ADR-0042`（标注 `r8`），将全会话 `Driver` 席位、`SwitchDriver`、`DriverChanged` 与非 Driver 端 `SendPrompt` 拒绝条款显式移入「§四 被否方案记录（永不翻案）」并指向本 ADR。

---

## 四、被否选项（防复发记录）

1. **仅在 `qaqh-gpui` 补调 `SessionRequest::Attach` 并保留后端 `is_driver` 门禁**：治标不治本；多窗口/多端重连或跨端同时对话时依然会随机触发 `PermissionDenied`，且继续背负 `SwitchDriver` UI 与状态机复杂度。
2. **保留 `SessionSnapshot` 里的 `driver_client_instance_id` 空字段作为“只读提示”**：违反《项目宪法》第 2 条（零兼容架构/零空壳字段），必须同窗物理删净，靠 `PROTOCOL_FINGERPRINT` 保证契约纯洁。
