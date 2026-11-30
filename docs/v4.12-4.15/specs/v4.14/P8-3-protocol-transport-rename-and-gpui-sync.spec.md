# SPEC: P8-3 — 协议与传输去黑话改名（`qaqh-protocol` / `qaqh-transport`、`SubagentTerminalKind` 单源化、`protocol_rev 4 → 5` 与 `../qaqh-gpui` 全 workspace 同步）

> **所属阶段**：`v4.14` 第 4 棒（r2 修订定稿） · **前置要求**：`P8-2` 已在 `../qaqh-wt-v4.14` 绿灯提交（活跃 crate = 21） · **下游交付**：`P8-4`（合并 `qaqh-llm` + 拆空物理删除 `qaqh-types`）
> **执行蓝图**：[V4_14_EXECUTION_PLAN.md](../../V4_14_EXECUTION_PLAN.md) · **架构 ADR**：[ADR-0058](../../../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md)、[ADR-0042](../../../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)

---

## 1. 勘察基线（`main @ 417e12f6` 实测）

| 源 Crate | 文件数 | 生产行 | fan-in | 归宿 |
|---|---:|---:|---:|---|
| `qaqh-core-vocab` | 7 | 1,296 | 12 | `crates/qaqh-protocol/src/`（补齐约 166 处公开项/字段的 `///` 文档注释） |
| `qaqh-ringing-v3` | 13 | 5,179 | 7 | `crates/qaqh-protocol/src/`（含 `build.rs`、`protocol_rev.txt`） |
| `qaqh-v3-transport` | 9 | 1,293 | 2 | `crates/qaqh-transport/` |

**前置拆雷事实（二审实码核实 + 所有者口径锁定）**：
1. **`SubagentTerminalKind` 同名冲突（P0-3，所有者拍板选 A）**：
   - `qaqh-core-vocab/src/agent.rs:333` 定义 3 变体（`Completed`/`Failed`/`Cancelled`，带 `#[serde(rename_all = "snake_case")]`），仅由 `SubagentTerminalNotification` 与 `qaqh-tool-core/src/v2/tests.rs:457` 使用；
   - `qaqh-ringing-v3/src/session.rs:223` 定义 4 变体（多 `TimedOut`），`../qaqh-gpui/crates/qaqh-gpui-session/src/timeline.rs:3735` 已完整匹配 4 变体；
   - 借 `protocol_rev 4 → 5` 机会**物理合并为单份 4 变体 `SubagentTerminalKind`**（保留 `#[serde(rename_all = "snake_case")]` 满足 JSON 断言，且 `postcard` 位置编码前 3 变体索引不变、第 4 变体为 `TimedOut`），消除漏网多胞胎 DTO。
2. **ALPN 显式豁免（P0-4，所有者拍板）**：
   - `crates/qaqh-ringing-v3/src/lib.rs:57` 的 `pub const RINGING_V3_ALPN: &[u8] = b"qaqh-ringing/3";`（及 `tests.rs:77` 断言）**保持不变**（不动 ADR-0042），从 `qaqh-protocol` 禁词检查中显式豁免 `b"qaqh-ringing/3"`，正文与脚本口径完全一致。
3. **`missing_docs` 工作量预估（P1-9）**：
   - `qaqh-core-vocab` 现存约 166 处公开项/字段（不含枚举变体）无 `///` 文档注释；并入 `#![deny(missing_docs)]` 的 `qaqh-protocol` 时必须补全（`build.rs` 剥注释，不影响指纹稳定性）。
4. **跨仓 `../qaqh-gpui` 耦合清单（P1-2）**：
   - `../qaqh-gpui/Cargo.toml` 消费 5 条后端 path 依赖：`qaqh-client`（保留）、`qaqh-ringing-v3`/`qaqh-core-vocab` → `qaqh-protocol`、`qaqh-v3-transport` → `qaqh-transport`、`qaqh-profile` → `qaqh-config = { path = "...", default-features = false }`；
   - 不仅 `qaqh-gpui-wire`/`qaqh-gpui-session`，**`qaqh-gpui-shell/src/daemon.rs:125`** 及 `settings_ui.rs`/`pages.rs`/`views.rs` 也直接消费 `qaqh_profile::*`——因此 GPUI 校验必须使用全 `--workspace` 编译。
   - `../qaqh-gpui/scripts/check-capabilities.py:7` 硬编码 `crates/qaqh-ringing-v3`，必须同步更新。

---

## 2. 冻结目标架构

### 2.1 新建 `crates/qaqh-protocol/` 合并 `qaqh-ringing-v3` + `qaqh-core-vocab`（-1 crate）
- **安全与依赖面宪法红线**：
  - 保持 `#![cfg_attr(not(test), forbid(unsafe_code))]` 与 `#![deny(missing_docs)]`（ADR-0055 豁免 A），补全 `core-vocab` 迁入项的 `///` 文档注释；
  - 仅允许 `serde`、`postcard`（`default-features = false, features = ["use-std"]`）、`bytes`（`features = ["serde"]`）、`thiserror`、`hex`；`[build-dependencies]` 仅允许 `sha2`；`[dev-dependencies]` 仅允许 `tempfile`；
  - `cargo tree --locked -p qaqh-protocol -e normal,build` 恒零 `serde_json`、恒零 `iroh`；
  - **注释与 `Cargo.toml` 零 V2/JSON 逃生禁词**：`crates/qaqh-protocol/` 中（含注释与 `Cargo.toml`）严禁出现 `axum_server`、`RINGING_V2`、`v2_stream`、`serde_json`、`skip_serializing_if`、`serde(..., tag|flatten|untagged|alias)`、`legacy_`、`compat_`；**唯一显式豁免**：握手 ALPN 常量 `RINGING_V3_ALPN = b"qaqh-ringing/3"` 保持不变。
- **`SubagentTerminalKind` 单源收敛**：
  - 保留唯一 `pub enum SubagentTerminalKind { Completed, Failed, Cancelled, TimedOut }`（带 `#[serde(rename_all = "snake_case")]`），删除重复定义；`SubagentTerminalNotification` 与 `SubagentTerminalView` 共同引用该单一定义；更新全仓（含 `qaqh-engine`、`qaqh-tool-core`、`../qaqh-gpui`）对 `SubagentTerminalKind` 的 `match` 分支确保完备；
- **单 crate 指纹生成器与版本递增**：
  - `crates/qaqh-protocol/build.rs` 改为单路径扫描 `crates/qaqh-protocol/src/**/*.rs`（排除测试文件），保留剥注释 + 折叠空白归一化算法；
  - `crates/qaqh-protocol/protocol_rev.txt` 递增 **`4` → `5`**；
- **ADR-0053 退场登记**：
  - 在 `crates/qaqh-protocol/src/team.rs` 模块头文档注释中显式标注 `AgentPath` 与 `TeamAgentSnapshot.parent_agent_path` 为 `27.0.0-alpha.1`（ADR-0053）退场目标；
- **物理删除**：`crates/qaqh-core-vocab/`、`crates/qaqh-ringing-v3/`。

### 2.2 `qaqh-v3-transport` 改名为 `crates/qaqh-transport/`（0 净增减）
- `git mv crates/qaqh-v3-transport crates/qaqh-transport`；
- 更新 `Cargo.toml` `name = "qaqh-transport"`、依赖改为 `qaqh-protocol = { path = "../qaqh-protocol" }`；
- 维持 `#![deny(unsafe_code)]`、`#![deny(missing_docs)]` 与 `cargo tree --locked -p qaqh-transport -e normal,build` 零 `serde_json` / 零 `iroh` 红线；
- **物理删除**：`crates/qaqh-v3-transport/`。

### 2.3 全仓消费者与 CI 同步
- 更新本仓所有引用方：`qaqh-client`、`qaqh-tool-core`、`qaqh-gitx`、`qaqh-subagent`、`qaqh-session`、`qaqh-tools`、`qaqh-engine`、`qaqh-daemon`、`qaqh-acp`；
- 更新 `.github/workflows/v3-ci.yml`：
  - 源码隔离扫描路径改为 `crates/qaqh-protocol crates/qaqh-transport/src crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3`；
  - 依赖树红线循环改为 `for crate in qaqh-protocol qaqh-transport`；
  - 测试步改为 `cargo test --locked -j2 -p qaqh-protocol -p qaqh-transport`；
- 根 `Cargo.toml` 更新 `members`（活跃 crate 21 → **20**），执行 `cargo update --workspace` 同步 `Cargo.lock`。

### 2.4 姐妹仓 `../qaqh-gpui` 独立分支全 workspace 同步
- 在 `../qaqh-gpui` 创建平级 worktree `../qaqh-gpui-wt-v4.14`（分支 `sync/v4.14-protocol-and-config`，不污染 `../qaqh-gpui` `main`）：
  1. 更新 `Cargo.toml` 后端依赖：`qaqh-protocol`、`qaqh-transport`、`qaqh-config = { path = "...", default-features = false }`（删除 `qaqh-ringing-v3`、`qaqh-core-vocab`、`qaqh-v3-transport`、`qaqh-profile`）；
  2. 更新全 workspace（含 `qaqh-gpui-wire`、`qaqh-gpui-render`、`qaqh-gpui-session`、`qaqh-gpui-shell`）所有导入与 `SubagentTerminalKind` 消费；
  3. 更新 `scripts/check-capabilities.py`：路径改为 `qaqh-protocol`（可接受环境覆盖 `QAQH_BACKEND_DIR` 便于 worktree 联调），并在 `forbidden` 正则补充旧 crate 名；
  4. 本切片在 `../qaqh-gpui-wt-v4.14` 跑通全 `--workspace` 编译检查（`P8-4` 变动 `profile::model` 后会再复验一次，`P8-5` 在 Reviewer 签 `GO` 前完成最终全 workspace 验真并确保正式路径指向 `../qaqh-backend/crates/...`）。

---

## 3. 允许修改白名单

- 本仓（`../qaqh-wt-v4.14`）：
  - 根 `Cargo.toml`、`Cargo.lock`、`.github/workflows/v3-ci.yml`
  - 新建：`crates/qaqh-protocol/**`、`crates/qaqh-transport/**`
  - 物理删除：`crates/qaqh-core-vocab/`、`crates/qaqh-ringing-v3/`、`crates/qaqh-v3-transport/`
  - 修改：全部消费上述三 crate 的活跃 crate `Cargo.toml` 与 `src/**` / `tests/**`
  - 台账回填：`docs/v4.12-4.15/V4_14_EXECUTION_PLAN.md`（仅 §七 `P8-3` 行）
- 姐妹仓（`../qaqh-gpui-wt-v4.14`）：
  - `Cargo.toml`、`Cargo.lock`、`scripts/check-capabilities.py`、`crates/**/{Cargo.toml,src/**}`

---

## 4. 越界停机条件

1. `qaqh-protocol` 或 `qaqh-transport` 依赖树出现 `serde_json` 或 `iroh`；
2. 除本切片明确批准的 `SubagentTerminalKind` 合并为单份 4 变体（`Completed`/`Failed`/`Cancelled`/`TimedOut`）、`protocol_rev.txt` `4 → 5` 及 `build.rs` 路径更新外，不得改变任何其他线缆 DTO 的字段顺序或 `Serialize`/`Deserialize` 布局，亦不得改动 ALPN `b"qaqh-ringing/3"`；
3. `../qaqh-gpui-wt-v4.14` 跑全 `--workspace` 检查发现 `qaqh-config --no-default-features` 缺少前端所需符号或引入重依赖。

---

## 5. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

for p in crates/qaqh-core-vocab crates/qaqh-ringing-v3 crates/qaqh-v3-transport; do
  test ! -e "$p"
done

# 幽灵引用门禁（仅扫 Cargo.toml/CI 与 Rust crate 路径 token）
! rg -n '\bqaqh-(core-vocab|ringing-v3|v3-transport)\b' \
  Cargo.toml crates/*/Cargo.toml .github/workflows/v3-ci.yml \
  --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'
! rg -n '\b(?:use|extern crate)\s+qaqh_(?:core_vocab|ringing_v3|v3_transport)\b|\bqaqh_(?:core_vocab|ringing_v3|v3_transport)::' \
  crates/ --glob '*.rs' --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'

# 宪法级协议隔离与零 V2/JSON 逃生禁词红线（ALPN b"qaqh-ringing/3" 显式豁免并断言未被误改）
! rg -n 'axum_server|RINGING_V2|v2_stream|serde_json|skip_serializing_if|serde\([^)]*(tag|flatten|untagged|alias)|legacy_|compat_' \
  crates/qaqh-protocol crates/qaqh-transport/src crates/qaqh-daemon/src/v3_server crates/qaqh-client/src/v3
rg -n 'b"qaqh-ringing/3"' crates/qaqh-protocol/src/lib.rs

for crate in qaqh-protocol qaqh-transport; do
  ! cargo tree --locked -p "$crate" -e normal,build | rg 'serde_json|iroh'
done
! cargo tree --locked -p qaqh-daemon -e normal,build | rg 'iroh'

# SubagentTerminalKind 全仓唯一定义 + protocol_rev == 5
count=$(rg -n '^pub enum SubagentTerminalKind\b' crates/ --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**' | wc -l)
test "$count" -eq 1
test "$(tr -d '[:space:]' < crates/qaqh-protocol/protocol_rev.txt)" = "5"

active=$(cargo metadata --no-deps --format-version 1 | python3 -c "import sys,json; print(len(json.load(sys.stdin)['packages']))")
echo "active workspace crates = $active"
test "$active" -eq 20

RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-protocol -p qaqh-transport -p qaqh-client -p qaqh-acp
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
test -z "$(git status --porcelain)"
```

> **姐妹仓同窗验证（全 workspace，含 `qaqh-gpui-shell`）**：
> 在 `../qaqh-gpui-wt-v4.14` 执行：
> `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-gpui/target cargo check --locked -j2 --workspace` + `python3 scripts/check-capabilities.py` 必须全绿。
