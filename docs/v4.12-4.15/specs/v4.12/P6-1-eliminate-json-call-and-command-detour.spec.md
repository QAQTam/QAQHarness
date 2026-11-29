# SPEC: P6-1 — 拔除 `v3_bridge` 全部 5 处 `json_call` 与 `ProviderModelUpsert` 伪装解码

> **所属阶段**：`v4.12` 第 2 棒 · **前置要求**：`P6-0` 绿灯合入 worktree · **下游交付**：`P6-2`（拆除 `qaqh-ringing` 与 `service_methods`）
> **工作区**：`../qaqh-wt-v4.12`（分支 `refactor/v4.12-async-service-and-demolish-v2-ghost`）
> **总蓝图**：[V4_12_TO_V4_15_REFORM_PLAN.md](../../V4_12_TO_V4_15_REFORM_PLAN.md) §四 `P6-1` · **架构 ADR**：[ADR-0054](../../../adr/0054-v4-12-async-service-and-v2-ghost-demolition.md) §2.2

---

## 1. 勘察基线：全部 6 处绕路位点（精确 `file:line`，一处不漏）

| # | 位置 | 原实现（绕路点） | 目标强类型直连方法（挂在 `QaqhService`） |
|---|---|---|---|
| 1 | `v3_bridge/config_account.rs:57` | `backend.json_call("config.load", json!({}))`（`ConfigRequest::LoadFull`） | `service.load_config_json() -> QaqhResult<serde_json::Value>` |
| 2 | `v3_bridge/config_account.rs:241` | `backend.json_call("config.load", json!({}))`（`config_section`） | 同上 `service.load_config_json()` |
| 3 | `v3_bridge/config_account.rs:396` | `account_call(backend, method, params)` 调 `backend.json_call(method, params)`（路由至 `service_methods::accounts::*`，涵盖 `account.siwc.*` 与 `account.ds.*` 全部方法） | 在 `QaqhService` 暴露直接强类型账号方法组（委托给新建模块 `crates/qaqh-runtime/src/service/accounts/`），`v3_bridge/config_account.rs` 按 `AccountRequest` 变体直调，彻底删除 `account_call` 字符串分发 |
| 4 | `v3_bridge/session.rs:172` | `backend.json_call("todo.list", json!({"session_id": ...}))`（`SessionRequest::GetTodos`） | `service.list_todos(session_id: &str) -> QaqhResult<qaqh_ringing_v3::TodoListSnapshot>`（直出权威 `TodoItemView` 6 字段，零 JSON 往返） |
| 5 | `v3_bridge/session.rs:395` | `backend.json_call("skills.catalog", params)`（`SessionRequest::ListSkills`） | `service.skills_catalog(cwd: Option<&str>) -> QaqhResult<SkillsCatalogSnapshot>`（强类型 Rust struct，零 `serde_json::from_value`） |
| 6 | `v3_bridge/config_account.rs:167-176` | 拼 `json!({ "type": "provider.model.upsert", "provider_id": ..., "model_id": ..., "model": model })` 再 `serde_json::from_value::<RingingCommand>` 只为拿 `model` 字段 | 直接 `serde_json::from_value::<qaqh_profile::ModelDef>(model)`（或调用与 `handlers/providers.rs` 同源的强类型解析函数），零 `RingingCommand` 中转 |

同时物理删除 `crates/qaqh-daemon/src/v3_bridge/mod.rs:316` 的 `RealBackend::json_call`。

---

## 2. 冻结目标落点与防上帝文件膨胀规则

> **核心纪律**：`crates/qaqh-runtime/src/service.rs` 当前 `1,455` 行（超千行红线，只减不增）。**严禁把账号/skills/todo/config 实现体直接堆进 `service.rs`**！

| 新建/目标模块（单文件非测试 `< 600` 行） | 承载内容 | `service.rs` 内接线 |
|---|---|---|
| `crates/qaqh-runtime/src/service/config_ops.rs` | `load_config_json(service: &QaqhService)`（迁移 `service/stats.rs::load_config` 的实际逻辑，保持脱敏/字段形状逐项一致） | 0 行（在 `config_ops.rs` 内直接 `impl QaqhService`） |
| `crates/qaqh-runtime/src/service/session_ops.rs` | `list_todos(session_id)`、`skills_catalog(cwd)` 及自有强类型返回结构 `SkillsCatalogSnapshot` / `SkillCatalogItem` / `SkillCatalogDiag` | 0 行（在 `session_ops.rs` 内直接 `impl QaqhService`） |
| `crates/qaqh-runtime/src/service/accounts/mod.rs`（及必要时拆 `siwc.rs` / `dsaccount.rs`） | 迁移 `ringing/service_methods/accounts.rs` 全部强类型入参/出参与 `impl QaqhService` 账号方法（`siwc_status`/`siwc_login_start`/`siwc_login_poll`/`siwc_logout`/`siwc_refresh`/`ds_status`/`ds_login_start`/`ds_login_poll`/`ds_logout`/`ds_select_model` 等，对照 `v3_bridge/config_account.rs` 实调清单逐一覆盖） | 0 行（子模块内直接 `impl QaqhService`） |

> **关键设计**：在子模块内使用 `impl super::QaqhService { pub fn ... }`，保证 `service.rs` **净增 0 行**（仅在 `crates/qaqh-runtime/src/service/mod.rs` 或 `service.rs` 模块声明处加 3 行 `mod`，且同期可删等价冗余注释或放至子模块）。

---

## 3. 被删中转层语义承接核对表（防静默丢语义）

实施前逐项核对 `service_methods::dispatch` 与 `handlers/` 原逻辑，确保一字不丢：

| 原 `json_call` 路径 | 必须保留的语义细节 | 新承接点 |
|---|---|---|
| `config.load` | 原 `service::stats::load_config` 返回的 camelCase 键名（如 `toolAllowlistEnabled`、`toolAllowlist` 等，供 `v3_bridge/config_account.rs:245` 切片与 `redact(value)` 消费） | `service/config_ops.rs::load_config_json` |
| `todo.list` | 从该 `session_id` 的 workspace `TodoStore` 读取条目并产出 6 字段 `TodoItemView` + `TodoCountsView`（与 `v4.11 D1-1` 四合一权威形状一致） | `service/session_ops.rs::list_todos` |
| `skills.catalog` | 传入 `cwd` 解析工作区根 + 扫描项目/用户级 skills + 返回 `skills` 与 `diagnostics` 两列表（含原错误语义） | `service/session_ops.rs::skills_catalog` |
| `account.*` | SIWC / DSAccount 状态查询、登录轮询、注销、刷新、模型同步（含 `sync_dsaccount_catalog_best_effort` 副作用触发！） | `service/accounts/` |
| `provider.model.upsert` | 原 `RingingCommand::ProviderModelUpsert` 的字段反序列化容错/校验与 `provider_model_upsert` 内部 `expected_revision` CAS 语义 | `v3_bridge/config_account.rs` 直解 + `service.provider_model_upsert` |

> **特别陷阱提醒（小模型极易漏掉）**：原 `service_methods/accounts.rs` 在 `dsaccount` 登录成功/状态变化后会触发 `service.sync_dsaccount_catalog_best_effort()` 或特定错误码映射；搬迁时务必全文逐行对照 `crates/qaqh-runtime/src/ringing/service_methods/accounts.rs`，严禁自己重写简化版！

---

## 4. 小模型防歪红线

1. **严禁新建换皮 `call_method(&str, Value)` / `dispatch_json`**：消灭 `json_call` 的本意是消除字符串路由与 JSON 编解码往返，不是换个名字继续 `match method { ... }`。
2. **本切片暂不删 `qaqh-ringing` 与 `service_methods.rs`**：`P6-1` 只负责让 `v3_bridge` 彻底摆脱 `json_call` 与 `ProviderModelUpsert` JSON 伪装；`service_methods.rs` 中若某段仍被旧 `qaqh-runtime` 集成测试调用，保留至 `P6-2` 一并物理处决，避免本切片爆改面过大。
   - 但 `ringing/service_methods/accounts.rs` 的逻辑已迁至 `service/accounts/` 后，`service_methods.rs` 可直接委托过去（防双份代码拷贝漂移），或待 `P6-2` 整文件删除。
3. **本切片保持 `QaqhService` 同步方法签名**（暂留既有 `RealBackend::blocking`，留给 `P6-3` 统一纯异步化）：严禁在 `P6-1` 跨切片混做 `P6-3` 异步改造！
4. **保持 `qaqh-core-vocab` / `qaqh-ringing-v3` 零改动**。
5. **所有新增 `.rs` 文件非测试代码严格 `< 600` 行**。

---

## 5. 红→绿反证契约

1. **静态红→绿**：改动前 `rg -n 'json_call\(' crates/` 命中 6 处、`rg -n 'ProviderModelUpsert' crates/qaqh-daemon/` 命中 1 处 → 改后均为 **0 命中**。
2. **行为回归反证**（落在 `crates/qaqh-daemon/src/v3_bridge/` 测试中）：
   - `ConfigRequest::LoadFull` + `ConfigRequest::GetSection(Tools)` 返回脱敏且含 `toolAllowlistEnabled` 的有效配置；
   - `SessionRequest::GetTodos` 与 `SessionRequest::ListSkills` 经真实 `RealBackend` 返回强类型 `TodoListSnapshot` / `SkillsCatalogView`；
   - `ConfigRequest::UpsertProviderModel`（无 `RingingCommand` JSON 绕路）走通新增与非法 JSON 拒绝（Fail-Closed）；
   - `AccountRequest` 至少覆盖 `SiwcStatus` 与 `DsAccountStatus` 的直调路径，确保 `account_map.rs` 映射零退化。

---

## 6. 允许修改白名单

- `crates/qaqh-daemon/src/v3_bridge/{mod.rs, config_account.rs, config_account/**, session.rs, tests.rs, regression_tests.rs}`
- `crates/qaqh-runtime/src/service.rs`（仅新增子模块 `mod` 声明，净增 `<= 5` 行；如能顺手减少则更好）
- `crates/qaqh-runtime/src/service/{config_ops.rs, session_ops.rs, accounts/**}`（新建域模块，单文件 `< 600` 行）
- `crates/qaqh-runtime/src/ringing/service_methods.rs` & `ringing/service_methods/accounts.rs`（仅改为转发或删去已无调用者的死分支，确保无 `dead_code` 告警）
- `docs/v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md`（仅回填 §九 `P6-1` 台账行）

---

## 7. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 目标清零
! rg -n 'json_call\(' crates/
! rg -n 'ProviderModelUpsert' crates/qaqh-daemon/
! rg -n 'account_call\(' crates/qaqh-daemon/

# 2. 零告警检查 + 精准测试
RUSTFLAGS="-D warnings" cargo check --locked -j2 -p qaqh-runtime -p qaqh-daemon
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-runtime --lib
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon v3_bridge -- --test-threads=1

# 3. 新增文件 < 600 行 & service.rs 不膨胀检查
python3 - <<'EOF'
import subprocess
for path in [
    "crates/qaqh-runtime/src/service/config_ops.rs",
    "crates/qaqh-runtime/src/service/session_ops.rs",
]:
    lines = open(path).read().splitlines()
    prod = next((i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"), len(lines))
    assert prod < 600, f"{path} too large: {prod}"
print("file size gate passed")
EOF

# 4. 主仓干净
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```

---

## 8. Reviewer 速审卡片（低成本验收）

1. `rg -n 'json_call\(|ProviderModelUpsert' crates/qaqh-daemon/` == 0；
2. 抽查 `service/accounts/` 是否完整保留了 `sync_dsaccount_catalog_best_effort` 与原错误映射（防重写丢副作用）；
3. `git diff --stat main..HEAD -- crates/qaqh-runtime/src/service.rs` 确认未向 `service.rs` 塞业务代码；
4. 复跑 `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon v3_bridge -- --test-threads=1` 全绿且 `0 warnings`。
