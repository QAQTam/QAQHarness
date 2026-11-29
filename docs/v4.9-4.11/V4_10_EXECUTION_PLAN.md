# V4.10 执行计划：内核纯血化与 Handoff 驱动单切片交付

> **最高约束**：[AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）· [ADR-0050](../adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)（`已采纳（未实施）`）· [ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md) · [ADR-0045](../adr/0045-core-vocab-tool-mode-and-catalog.md) · [ADR-0046](../adr/0046-native-structured-visualization-no-webview.md) · [ADR-0047](../adr/0047-audit-and-journal-consolidation.md) · [ADR-0048](../adr/0048-permanently-abolish-session-driver-seat.md) · [ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)
>
> **工程定位**：紧承 `main` 上已合入的 `v4.9`（commit `f8bf676c`），成为 `v4.11` 桌面端真机联调封板前的最后一次内核架构换血：彻底清除 `qaqh-ringing-contract`、`v3_bridge/projection/`、`qaqh-types/src/tool_result.rs`、`Mutex<AgentRegistry>`、`GLOBAL_TRUSTED` 与三大 2,200+ 行上帝文件。

---

## 一、核心原则：为什么用「Plan + Spec + QAQHarness `handoff`」替代单会话强推

复盘 `v4.9` 实施过程中的断点与弱化缺陷，小模型并非不懂 Rust 语法，而是在长上下文、跨 crate 编译压力和上下文压缩下极易发生五类系统性退化：
1. **占位混编**：用 `Default::default()` / `None` / 空 `Vec` 填掉新增字段以求编译先过；
2. **断点弃接**：写了结构化投影或工具函数，却不接入调度/审计/视图上游消费链；
3. **断言退水**：原有测试变红时改弱或删掉具体内容断言，只保留计数或 `is_ok`；
4. **偷留退路**：遇到迁移摩擦时保留 compat 壳或静默 Fail-Open；
5. **膨胀上帝文件**：懒得新建模块化子文件，继续往 `store.rs` / `session_loop.rs` 堆逻辑。

相比被动等待上下文触发强制压缩，QAQHarness 原生具备 **`handoff` 内核封箱续推机制**（[ADR-0016](../adr/0016-handoff-kernel-fork.md)）：模型主动收尾并写出自包含的交接文档，新会话以全新干净上下文从下一个切片直接起步。由此带来三项确定性优势：
- **零上下文污染**：每个会话只加载 1 份当前切片的刚性 Spec（`150–250` 行）+ 上个会话 `handoff` 锚点（`< 50` 行），不再背负前序切片几十轮探索与报错日志；
- **硬边界可审计**：模型被物理锁定在单切片允许触达的文件白名单内，验收门禁脚本一键判绿才允许发起 `handoff`；
- **撞墙即停不胡改**：Spec 中显式列明 `Escalation Triggers`（越界停机条件），一旦触发，禁止强行绕过，必须封箱上报或在当前点向人类请求裁决。

---

## 二、QAQHarness `handoff` 单切片标准施工协议

每个切片严格对应 **至少 1 个独立会话**（禁止同一个会话连续跨两个切片施工）：

### 每会话 5 步标准流
1. **进场定向**：
   - 读取 `docs/v4.9-4.11/V4_10_EXECUTION_PLAN.md`（仅序言与当前切片行）及对应 `specs/v4.10/P5-X-*.spec.md`；
   - 确认工作目录位于独立平级 worktree（禁止直接污染 `main`，禁止 `git checkout`）；
   - 先采集环境状态（`CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target`、`-j2`）。
2. **先立反证红灯**：
   - 依据当前切片 Spec §4（Red → Green Test Contract）先补齐或激活反证测试与静态门禁，观察预期失败或待实现边界。
3. **严格按冻结签名与真值表实施**：
   - 逐字对照 Spec §1（Frozen Signatures）与 §2（Field-Level Dataflow Matrix）编写代码；
   - 严守 §3 文件白名单与 `< 600` 行红线；不得修改无关 crate，不得静默改弱 Spec 之外的已有测试。
4. **跑通机器验收脚本**：
   - 原样执行 Spec §6 的 **Machine Verification Script**；
   - 仅当 **全部命令 exit 0**（任何 pre-existing 环境先在失败需逐条按实记录，不得笼统报全绿）且本切片改动已清晰 commit 后，才允许进入第 5 步。
5. **调用 `handoff` 交付下一棒**：
   - 交接文档必须包含下列结构化要素，以便下一会话零摸索起跑：

```markdown
## Handoff Summary: P5-X -> P5-(X+1)
- Branch & Worktree: `<branch>` @ `<worktree_path>`
- HEAD Commit: `<sha>` (`git log -1 --oneline`)
- Verified Gates: `<命令 + 精确 passed/failed 数据>`
- Frozen Interfaces Landed: `<下游切片需要 import/依赖的新增模块与签名清单>`
- Known Unverified Scope / Notes: `<本切片边界之外的发现，不得隐瞒>`
- Next Slice Entry: Read `docs/v4.9-4.11/specs/v4.10/P5-(X+1)-*.spec.md` first.
```

---

## 三、切片依赖拓扑与里程碑

```text
  [P5-0] 词汇归口与 V3 ToolArtifactView / ToolFailureView 冻结
     │
     ▼
  [P5-1] 纯血新 SQLite (schema=20) + V3 SessionOwner + 工具 crate 脱钩 contract
     │
     ▼
  [P5-2] SessionLoop 纯 Effect 状态机 + 4 Trait 替代 session_loop.rs
     │
     ▼
  [P5-3] Per-Root Actor 消除 Mutex<AgentRegistry> + TrustedFolderStore 消除 GLOBAL_TRUSTED
     │
     ▼
  [P5-4] v3_bridge 直通 V3 流 + 物理删除 ringing-contract / projection / tool_result.rs
```

| 切片 | 目标摘要 | 刚性 Spec | 核心产物与清零红线 |
|---|---|---|---|
| **P5-0** | 词表归口 `qaqh-core-vocab` + `qaqh-ringing-v3::ToolCallView` 直通 `ToolArtifactView` / `ToolFailureView` | [P5-0-v3-vocab-and-tool-view.spec.md](specs/v4.10/P5-0-v3-vocab-and-tool-view.spec.md) | 零 `serde_json`、零 `V3` 前缀、零 `skip_serializing_if`/`serde(default)`、`PROTOCOL_REV` bump |
| **P5-1** | 纯血 SQLite（`SCHEMA_VERSION=20`，零兼容迁移）+ V3 `SessionOwner` + `process-tools`/`gitx`/`subagent` 脱钩旧契约 | [P5-1-pure-sqlite-and-v3-owner.spec.md](specs/v4.10/P5-1-pure-sqlite-and-v3-owner.spec.md) | `qaqh-session/src/db/` & `owner/` 单文件 `< 600` 行；旧库 `<=13` Fail-Closed；4 crate 清零 `qaqh-ringing-contract` |
| **P5-2** | `SessionLoop` 纯内存 Effect 状态机 + 4 窄 Trait + 薄驱动器物理替换 2,601 行 `session_loop.rs` | [P5-2-session-loop-effect-sm.spec.md](specs/v4.10/P5-2-session-loop-effect-sm.spec.md) | 状态机确定性表驱动覆盖全转移；保留并发波次/短路/首回合冻结；断开 `ToolResult` 与 `qaqh-ringing-contract` |
| **P5-3** | `RootDirectory` + Per-Root Actor 根除 `Mutex<AgentRegistry>`；`TrustedFolderStore` 根除 `GLOBAL_TRUSTED` | [P5-3-per-root-actor-and-trusted-store.spec.md](specs/v4.10/P5-3-per-root-actor-and-trusted-store.spec.md) | `Mutex<AgentRegistry>` 与 `GLOBAL_TRUSTED` 为 0；跨根并发零阻塞反证（`< 10ms`）绿 |
| **P5-4** | `v3_bridge` 直通 V3 事件流 + 整目录删除 `qaqh-ringing-contract/`、`v3_bridge/projection/`、`tool_result.rs` | [P5-4-demolish-contract-and-projection.spec.md](specs/v4.10/P5-4-demolish-contract-and-projection.spec.md) | 全仓 `cargo check --workspace --all-targets` 绿；旧契约/投影引用恒为 0；V3 不变量全绿 |

> **显式解耦项（不入 P5-0..P5-4 主线）**：
> - [ADR-0046](../adr/0046-native-structured-visualization-no-webview.md)（原生结构化可视化组件 DTO 冻结）可作为独立切片 `P5-V` 在 `P5-4` 之后或 `v4.11` 桌面联调启动时单开；
> - [ADR-0047](../adr/0047-audit-and-journal-consolidation.md) 显式单写者文件账本保持独立，不并入 `v4.10` SQLite；
> - `../qaqh-gpui` 桌面侧 UI 对新版 `PROTOCOL_REV` 与 `ToolArtifactView` / `ToolFailureView` 的适配落入 `v4.11` 全量桌面联调封板。

---

## 四、Worktree、资源保护与合入纪律

1. **单活跃平级 worktree**：
   - 从 `main` 切出单个 worktree，如 `git worktree add ../qaqh-wt-v4.10 -b refactor/v4.10-kernel-pure-v3`；
   - `P5-0..P5-4` 可在该分支上按切片依次 commit + `handoff` 推进（确保每切片结束都可独立通过本切片门禁后再交下一棒），验收通过后由强模型或人工审阅后 `--no-ff` 合入 `main` 并立即删 worktree。
2. **宿主机资源守卫（7.7 GiB RAM / 8 核基线）**：
   - 所有 Cargo 命令必须显式携带 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` 与 `-j2`；
   - 严禁每改数行就触发全仓 `--release` 编译或无 `-p` 全量重跑。
3. **Git 与代码规模纪律**：
   - 全仓禁用 `git checkout`，只允许 `git switch` / `git worktree` / `git restore`；
   - 禁止使用 `rg -rn`；
   - 新增与改写生产文件严格控制单文件 `< 600` 行非测试代码（宪法 #8）。

---

## 五、链接校验修正说明

- 所有 Spec 路径均位于本目录 `specs/v4.10/` 下：
  - [specs/v4.10/P5-0-v3-vocab-and-tool-view.spec.md](specs/v4.10/P5-0-v3-vocab-and-tool-view.spec.md)
  - [specs/v4.10/P5-1-pure-sqlite-and-v3-owner.spec.md](specs/v4.10/P5-1-pure-sqlite-and-v3-owner.spec.md)
  - [specs/v4.10/P5-2-session-loop-effect-sm.spec.md](specs/v4.10/P5-2-session-loop-effect-sm.spec.md)
  - [specs/v4.10/P5-3-per-root-actor-and-trusted-store.spec.md](specs/v4.10/P5-3-per-root-actor-and-trusted-store.spec.md)
  - [specs/v4.10/P5-4-demolish-contract-and-projection.spec.md](specs/v4.10/P5-4-demolish-contract-and-projection.spec.md)

---

## 六、实施进度（按实回写，2026-11-29 收官）

| 切片 | 状态 | 提交 |
|---|---|---|
| P5-0 | ✅ 完成 | `82b00a71` |
| P5-1 | ✅ 完成 | `cdb6f748` |
| P5-2 | ✅ 完成 | `c6591092` |
| P5-3 | ✅ 完成 | `4286ff84` |
| P5-4 | ✅ 完成 | `87765994` + 审计整改收官提交（worktree `../qaqh-wt-v4.10`，分支 `refactor/v4.10-kernel-pure-v3`） |

- 收官验收与审计整改：修复 `qaqh-core-vocab/src/domain.rs` 注释触发 `v3-ci.yml` 静态门禁的问题、接通 `ToolExecResult.failure` 经 `tool_execute`/`tool_settlement` 直达 `ToolCallView.failure`（附红→绿反证 `execute_preserves_v2_failure_card_from_tool_execute`）、拆出 `exec_session/types.rs` 与 `execution_audit.rs` 实现超千行文件净减、清理编译警告并递增 workspace 版本至 `4.10.0`。
- `v4.10 → v4.11` 交接要点（GPUI/TS 对齐清单）见 ADR-0050「未验范围」：`PROTOCOL_REV` 同步、`ToolCallView`/`ToolOutputPayload` 换型后的 TS 导出重生成、`EmitActivity` 接通、`TodoItemView` 双形状收敛、vocab 枚举 JSON 面 snake_case 遗漏清单。
