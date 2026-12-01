# SPEC: P9-1 — `HS-02`（端到端协议保真与流式真增量）+ `HS-04`（故障注入与 Fail-Closed 安全红线）

> **所属阶段**：`v4.15` Phase B 第 2 棒 · **工作树**：`../qaqh-wt-v4.15`（分支 `feat/v4.15-hard-standard-and-memory`） · **前置要求**：[P9-0](P9-0-hs01-static-gate-and-ci.spec.md)（`HS-01` 与 `ci.yml`）已通过并提交 · **下游交付**：[P9-2](P9-2-hs03-concurrency-aging-and-hs06-extensibility.spec.md)（`HS-03` 并发/老化 + `HS-06` 准入契约）
> **执行蓝图**：[V4_15_EXECUTION_PLAN.md](../../V4_15_EXECUTION_PLAN.md) · **审阅手册**：[V4_12_TO_V4_15_REVIEWER_GUIDE.md](../../V4_12_TO_V4_15_REVIEWER_GUIDE.md) §四.4

---

## 1. 结构落点拆雷（严禁误建 `qaqh-daemon/src/lib.rs`）

实码核验：`crates/qaqh-daemon/` 为纯二进制 crate（仅有 `src/main.rs`，无 `src/lib.rs`）。外部 `crates/qaqh-daemon/tests/*.rs` 无法直接引用 `v3_bridge` / `v3_server`。
- 本切片沿用 `v3_bridge/regression_tests.rs` 与 `v3_server/invariants/` 既有范式，在 `crates/qaqh-daemon/src/hard_standard/` 建立测试模块树：
  - `crates/qaqh-daemon/src/hard_standard/mod.rs`（公共测试脚手架：拉起真实 `QaqhService` + `RealBackend` + `V3Server` + 本地 UDS/Pipe + `V3Client`，严禁手工拼中间结构体绕过真实热路径，防范 Reviewer 手册案底 #1/#9）
  - `crates/qaqh-daemon/src/hard_standard/e2e.rs`（`HS-02`）
  - `crates/qaqh-daemon/src/hard_standard/faults.rs`（`HS-04`）
- `crates/qaqh-daemon/src/main.rs` 仅新增 2 行 `#[cfg(test)] mod hard_standard;`；单文件行数 `< 600`（严守宪法 #8）且零非豁免注释（ADR-0055）。

---

## 2. `HS-02`：端到端协议保真与流式真增量红线（`hard_standard::e2e::`）

全部用例必须经由真实 **`QaqhService` → `RealBackend` → `V3Server` → UDS/Pipe `MuxTransport` → `V3Client`** 全链路跑通（使用本地受控 mock HTTP provider 端点注入确定性流式分片，不得绕过 `TurnEngine` / `SessionOwner` / `DeltaCoalescer`）：

1. **`hs02_streaming_chinese_deltas_concat_equals_final_verbatim`**：
   - 多轮会话，Provider 分 ≥10 个多字节中文/UTF-8 分片发送 `ReasoningDelta`、`AnswerDelta` 与 `ToolArgumentsDelta`；
   - 客户端按消费端真实行为（对每帧 delta 执行 `push_str`）拼接；
   - **硬断言**：① 至少收到多帧独立增量（非退化成单帧整包）；② 拼接结果**逐字等于**最终 `BlockFinal` 与 SQLite 落库文本（永不复发 2026-11-29 $O(n^2)$ 复读 Bug，禁写 `.last() == Some(expected)` 宽松断言）；③ `TimelineAppended` 的 `ord` 严格单调递增无跳号、无回退。
2. **`hs02_structured_tool_artifact_and_sanitized_failure_verbatim`**：
   - 经真实工具执行器触发一次成功文件/命令工具（产生 `ToolArtifactView`）与一次带内部敏感上下文 `with_cause("INTERNAL_SECRET_HS02_NEVER_LEAK")` 的失败工具（产生 `ToolFailureView`）；
   - **硬断言**：① 客户端通过 V3 收到的 `ToolArtifactView` 字段与工具执行结果完全一致；② `ToolFailureView` 结构化错误码与公开消息完整送达，且全线缆帧及客户端收到的任意文本字段**物理不含 `"INTERNAL_SECRET_HS02_NEVER_LEAK"`**。
3. **`hs02_delete_session_delivers_session_removed_under_50ms`**：
   - 在已订阅事件流上通过 `V3Client` 发起 `DeleteSession`；
   - **硬断言**：`SessionRemoved` 帧在 **`< 50ms`** 内送达（证明走 `SessionOwner` 单总线直推，绝非轮询）。
4. **`hs02_idle_unload_and_cold_reload_preserves_timeline_and_order`**（与 Phase A `M0` 联动）：
   - 会话完成一轮并落库后，断开订阅并触发 `unload_idle_sessions(1)` 确认卸载；随后重新通过 `V3Client` 拉取快照并续发第二轮；
   - **硬断言**：冷恢复热接续零消息丢失、零重复投递、`ord` 续接单调。

---

## 3. `HS-04`：故障注入与 Fail-Closed 安全红线（`hard_standard::faults::`）

1. **`hs04_sqlite_rejects_legacy_n_minus_1_and_future_schema_fail_closed`**：
   - 实测当前 `qaqh-session` `SCHEMA_VERSION = 20`（若 `L0` 升至 `21` 则按 `SCHEMA_VERSION` 常量动态取值）；
   - 分别构造 `user_version = 13`（旧代际）、`user_version = SCHEMA_VERSION - 1`（N-1）与 `user_version = 999`（未知未来版本）的 SQLite 文件并尝试 `Db::open`；
   - **硬断言**：三种情况全部返回 `Err`（Fail-Closed 拒绝打开，绝不静默迁移或清空覆盖）。
2. **`hs04_handshake_rejects_protocol_rev_and_fingerprint_mismatch`**：
   - 分别伪造错误的 `protocol_rev`（如 `PROTOCOL_REV - 1` / `PROTOCOL_REV + 1`）与篡改 1 字节的 `PROTOCOL_FINGERPRINT` 向真实 `V3Server` 发起握手；
   - **硬断言**：服务端直接 Fail-Closed 拒握并返回明确版本/指纹不匹配错误。
3. **`hs04_disconnect_keeps_inflight_exec_alive_and_reconnect_replays_idempotently`**：
   - 启动一个在飞命令/回合后强制断开 `V3Client` 传输连接；使用同一 `command_id` 重连并带 `since_seq` 重订阅；
   - **硬断言**：① 断联不杀在飞子进程；② 重连后按 `since_seq` 无缝补齐断联期间全部帧（无缺帧、无乱序）；③ 重复提交相同 `command_id` 命中幂等回执、不二次执行副作用。
4. **`hs04_security_and_runtime_faults_fail_closed_without_zombie_running`**：
   - 覆盖四类故障注入，每类都断言明确失败收口且会话最终回到 `Idle`（**绝不滞留僵尸 `Running` 态**）：
     - 工作区越权路径 / 符号链接逃逸读写；
     - 权限明确拒绝（`Deny`）与生命周期 Hook 返回 `Blocked`；
     - Provider SSE 流中途 TCP 重置/掐流（在耗尽重试后 Fail-Closed 落终态错误而非挂死）。

---

## 4. CI 接入

- 在 `.github/workflows/ci.yml` 增加强阻断测试步：
  - `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::e2e:: -- --test-threads=1`
  - `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::faults:: -- --test-threads=1`

---

## 5. 允许修改白名单

- 新增：`crates/qaqh-daemon/src/hard_standard/{mod.rs, e2e.rs, faults.rs}`
- 修改：`crates/qaqh-daemon/src/main.rs`（仅新增 `#[cfg(test)] mod hard_standard;`）、`.github/workflows/ci.yml`
- 若发现真实产品缺陷导致某项 `HS-02`/`HS-04` 失败，**先保留红灯复现记录再修根因**，并如实记入台账（严禁弱化断言）
- 台账回填：`docs/v4.12-4.15/V4_15_EXECUTION_PLAN.md`（§五 `P9-1` 行）

---

## 6. 越界停机条件

1. 测试绕过 `V3Server` / UDS / `V3Client` 直接在内存拼 DTO 假冒 E2E → **立即停机**重写。
2. 任一 `HS-02` / `HS-04` 子套单跑耗时 `>= 30s` 或出现偶发竞态（连跑 3 次必须 3/3 绿）→ **立即停机**消除定时抖动根因。

---

## 7. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

bash scripts/hard-standard-static.sh --base main
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

for i in 1 2 3; do
  cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::e2e:: -- --test-threads=1
  cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon hard_standard::faults:: -- --test-threads=1
done

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```
