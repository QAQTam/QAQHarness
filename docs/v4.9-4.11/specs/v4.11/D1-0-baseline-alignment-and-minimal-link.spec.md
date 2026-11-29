# SPEC: D1-0 — 双仓基线对齐与最小联通

> **所属阶段**：`v4.11` 第 1 棒 · **前置要求**：`v4.10` P5-0..P5-4 收官（`main @ a4008ed8`）· **下游交付**：`D1-1` → `D1-2` → `D1-3`
> **本切片职责**：让 `../qaqh-gpui` 在 `--locked` 下零摩擦接入 `v4.10`（含 2026-11-29 流式真增量修复）后端，确认两端 `PROTOCOL_REV = 2` + `PROTOCOL_FINGERPRINT` 握手绿灯；完成 daemon 旧库 Fail-Closed 拒绝与提示复核。
> **总计划**：[V4_11_EXECUTION_PLAN.md](../../V4_11_EXECUTION_PLAN.md) §三 `D1-0`。

---

## 1. 基线事实（勘察留痕，2026-11-29）

| 项 | 现状 | 结论 |
|---|---|---|
| 流式真增量热修 | `main @ 677ca1cf`（`provider_display.rs` 三路增量切片，`AnswerDelta` / `ReasoningDelta` / `ToolArgumentsDelta`） | **已合入**，无需后端动作 |
| `PROTOCOL_REV` | `crates/qaqh-ringing-v3/protocol_rev.txt = 2` | 维持不动；`D1-1` 的 wire 变化由 `build.rs` 指纹自动失效兜底（见 D1-1 §7） |
| 后端版本位 | 根 `Cargo.toml:85` = `4.10.0` | 本切片**不改版本**；`4.11.0` 递增归 `D1-3` 封板 |
| GPUI 依赖位 | `../qaqh-gpui` HEAD 仍停在旧锁，但工作区已有未提交变更 `M Cargo.lock`（后端 path 依赖已对齐 `4.10.0`） | 本切片核对 `--locked` 编译通过后在 GPUI worktree 正式提交 |
| 旧库拒绝现状 | `crates/qaqh-session/src/db/mod.rs:76-77` `DbError::UnsupportedSchema` 仅英文提示、无稳定机器码；`crates/qaqh-runtime/src/service.rs:100-101` 直接 `.expect("open business database")` panic（`store.rs` 已于 `v4.10 P5-1` 物理删除） | 需补薄接线：稳定机器码 + 中文重建指引 + daemon 非零体面退出 |

## 2. 动作清单

### 2.1 后端侧（本仓，`../qaqh-wt-v4.11` worktree）
1. **基线编译自证**：`cargo check --locked -j2 --workspace` 全绿。
2. **旧库 Fail-Closed 提示复核与薄接线**（计划 §三 `D1-0.5`；**范围拍板：仅验证 daemon Fail-Closed 拒绝与日志/stderr 提示，不新增 GPUI 诊断文件/弹窗传递通道**）：
   - 用 `schema < 20`（任意 `found != 20`）的存量 `qaqh.db` 启动 `qaqh-daemon run`；
   - 目标行为：daemon **拒绝启动**（Fail-Closed，非零退出码，不静默建库/覆盖），stderr/错误输出同时含 ① 稳定机器码（如 `QAQH_DB_UNSUPPORTED_SCHEMA`）与 ② 中文删库重建指引；
   - 实现边界：在 `crates/qaqh-session/src/db/mod.rs` 补全 `DbError::UnsupportedSchema` 文案（机器码 + 中文指引）；若 `QaqhService::init` 直接 panic 导致信息噪声过大，允许在 `crates/qaqh-runtime/src/service.rs`（1,429 行上帝文件，严守 ≤ 10 行薄接线）或 `crates/qaqh-daemon/src/server.rs` 补体面非零退出接线。
3. **本切片后端交付物 = 验证证据**（含薄接线反证），登记入 [D1-3 验收日志](D1-3-desktop-acceptance-and-v4110-seal.spec.md) 引用的 `V4_11_ACCEPTANCE_LOG.md`。

### 2.2 姊妹仓侧（`../qaqh-gpui-wt-v4.11`，分支 `feat/v4.11-v410-sync-and-desktop-seal`）
1. 核对并提交 `Cargo.lock`（确认后端 path 依赖为 `4.10.0`），`cargo check --locked -j2` + `scripts/check-capabilities.py` 全绿；
2. `timeline.rs` 补 `v4.9` 静态 MCP 工具（`mcp_list` / `mcp_call`）中文摘要、图标、分桶；
3. `settings_ui.rs:1279` 标签 `"RingingV2 契约"` → `"RingingV3 契约"`；同步修正 `terminal.rs` / `terminal_panel.rs` 注释。

### 2.3 最小联通冒烟（双仓联测，本切片完成闸门）
- GPUI 起 daemon → `PROTOCOL_REV = 2` + 指纹握手通过 → 发起一轮对话 → 流式正文/思考/工具参数三路增量**无复读、无乱序**；
- 冒烟证据（窗口截图或 daemon 日志摘录）入验收日志。

## 3. 红→绿反证要求

本切片为基线对齐，不新增协议契约；唯一反证对象是 **daemon 旧库拒绝路径**：
- 红：`schema < 20` 旧库启动 `qaqh-daemon run` → 当前报错缺少稳定机器码与中文重建指引（且触发 `.expect` 裸 panic）；
- 绿：明确非零退出 + 稳定机器码（`QAQH_DB_UNSUPPORTED_SCHEMA`）+ 中文删库重建指引，且旧库文件不被篡改（Fail-Closed）。

## 4. 边界

- **白名单（后端）**：
  - `crates/qaqh-session/src/db/mod.rs`（仅 `DbError::UnsupportedSchema` 错误文案及单元测试）；
  - `crates/qaqh-runtime/src/service.rs`（可选，上帝文件 1,429 行：≤ 10 行薄接线）；
  - `crates/qaqh-daemon/src/server.rs`（可选，入口错误转非零体面退出）。
- **禁止触碰**：协议类型（`qaqh-ringing-v3/src/**`、`qaqh-core-vocab/src/**`）、`PROTOCOL_REV`、版本号；V2 冰封面（宪法 #7）；`qaqh-client/src/discovery.rs`（留给 D1-2）；
- **零新依赖**。

## 5. Machine Verification

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-session --test schema_v11_to_v12
python3 ../qaqh-gpui/scripts/check-capabilities.py
cargo check --manifest-path ../qaqh-gpui/Cargo.toml --locked -j2 -p qaqh-gpui-wire
```

## 6. Handoff Exit Criteria

- 双仓 `PROTOCOL_REV = 2` + 指纹握手绿灯证据；
- daemon 旧库拒绝路径实测证据（含稳定机器码原文与非零退出码）；
- 台账行 `D1-0` 翻绿并填双仓 SHA。
