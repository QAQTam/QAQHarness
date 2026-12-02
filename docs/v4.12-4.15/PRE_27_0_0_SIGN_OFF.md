# `PRE_27_0_0_SIGN_OFF` — `27.0.0` 准入签发报告（`v4.15` 收官）

> **签发对象**：`v4.15`（Phase A `M0`/`M1`/`L0` + Phase B `P9-0`–`P9-3`）对后端 `main` 的 `--no-ff` 合入，以及对 `27.0.0-alpha.1`（[ADR-0053](../adr/0053-agent-teammate-peer-model.md) + PTC / Code Mode v2 + Mobile）正式开工的准入。
> **报告性质**：机器实测汇录 + 未验/偏离/遗留的诚实登记（宪法 #10 / #12 / #13）。本报告**不代替 Reviewer 裁决**，也**不含 `GO` 结论**——`GO` 只能由 Reviewer 亲手复跑 [P9-3 spec](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 后签署。
> **实测机**：8 核 / 7.7 GiB RAM Linux（`7.4.0-rc5-1-mainline` / `x86_64`），共享 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target`，一律 `-j2`（宪法 #14）。
> **工作树**：`/home/qaqtam/项目/qaqh-backend/.qaqh/worktree/v415`（分支 `feat/v4.15-hard-standard-and-memory`，自 `main @ d3ab4810` 切出；截至本报告**领先 `main @ 5f001105` 15 笔、落后 1 笔**）。
> **签发起草日期**：2026-12-02 · **起草**：`v4.15` 第 4 棒接力会话（后端侧），**待 Reviewer 终签**。

---

## 〇、结论摘要（先给裁定口径）

| 维度 | 机器实测状态 | 证据位置 |
|---|---|---|
| `HS-01` 反腐结构静态铁闸 | ✅ 10 门全绿（失败门数 = 0） | 本报告 §二.1 |
| `HS-02` E2E 保真与流式真增量 | ✅ 4 / 4 绿 | §二.2 |
| `HS-03` 并发 / 32 MiB 泄洪 / 100h 老化 / 工具波次 | ✅ 4 例全绿；② 的 RSS 不稳定已于 2026-12-02 定因收口（`155964e1`，整包连跑 3×`120/120` 绿，红线未动） | §二.3 / §十.1 |
| `HS-04` 故障注入 Fail-Closed | ✅ 5 / 5 绿 | §二.4 |
| `HS-05` 双仓 GPUI 联动 | ✅ **4 / 4 全绿**（2026-12-02 本报告复跑，前端 `M2`/`M3` 已落分支 `1f42e72`） | §二.5 |
| `HS-06` PTC / Teammate 准入 | ✅ 2 / 2 绿 | §二.6 |
| `M0` / `M1` / `L0`（Phase A 后端） | ✅ 已实施（`2265347a` / `0a915be2` / `062a3882`） | §三 |
| `M2` / `M3`（Phase A 前端） | ✅ 已在 `perf/v4.15-gpui-memory-and-render @ 1f42e72` 落地（基线 `b11c4d8`），待双仓合入 | §三.4 |
| 版本位 / 协议不变式 | ✅ `4.15.0`、`PROTOCOL_REV = 5`、指纹零漂移 | §四 |
| 双仓 `--no-ff` 合入 `main` | ❌ 未执行（需 Reviewer 签 `GO`，且前端线未就绪） | §九 |

**裁定口径（如实）**：截至 2026-12-02，两项硬阻断 **均已收口**，机器验收面已具备 `GO` 条件，但 **`GO` 仍只能由 Reviewer 亲手复跑后签署**（本报告为起草方自证）：

- **`B1` 前端线缺口（已收口，2026-12-02）**：`../qaqh-gpui` 6 个在途 WIP 已按所有者指示归档为 `main @ b11c4d8`；`M2`/`M3` 在 `perf/v4.15-gpui-memory-and-render @ 1f42e72` 落地，`HS-05` 四道脚本本报告亲自复跑 **4/4 全绿**（见 §二.5）。**仍未做**：双仓 `--no-ff` 合入与合入后对正式目录的闭环复跑（须在 `GO` 之后）。
- **`B2` `HS-03` ② 的 RSS 门不稳定（已收口，2026-12-02）**：原状为单进程隔离 6/6 绿（`103.7–124.2 MiB`）、整包同进程 **4 次红 2 次**（最差 `149,970,944 B = 143.0 MiB`）。经所有者裁定「先插桩定因」后定位为**测试装置自身保留 32 MiB 帧副本**，gate 改为边收边弃 + 聚合计数（红线 `128 MiB` 未动），收口提交 `155964e1`，整包连跑 **3 次 `120/120` 全绿**。全过程见 §十.1。

两项阻断的处置建议见 §九，均**未**由本棒自行降级或放水。**所有者已于 2026-12-02 当场裁定处置口径（`B2` 开插桩小切片先定因、`B1` 先归档用户 WIP 再让 `M2`/`M3` 变基），权威记录见 §十。**

---

## 一、验收环境与基线

| 项 | 真值 |
|---|---|
| 分支 / 工作树 | `feat/v4.15-hard-standard-and-memory` @ `.qaqh/worktree/v415` |
| 分支基线 | 自 `main @ d3ab4810`（`docs(v4.15): 落盘 v4.15 执行蓝图与切片规格`）切出 |
| 当前 `main` | `5f001105`（`docs(adr-0059): 追记 12-01/12-02 实测降本数据…`，**不在本分支上**，落后 1 笔） |
| 分支提交数 | 15 笔（见 §一.1） |
| 宿主机 | 8 核 / 7.7 GiB RAM / 磁盘可用 136 GiB（开工预检，宪法 #14） |
| 编译并发 | 恒 `-j2`、共享 `CARGO_TARGET_DIR`，前后端不并发编译 |

### 一.1 本分支提交清单（`git log --oneline main..HEAD`）

| SHA | 内容 |
|---|---|
| `2265347a` | `M0` 后端内存 P0 止血 |
| `0a915be2` | `M1` `mimalloc` + Tokio 线程上限 + SQLite 页缓存收敛 |
| `3c3de8b6` | `L0` 冻结 [ADR-0060](../adr/0060-qaqh-llm-unified-message-model.md) |
| `d66a72a7` | `P9-0` `HS-01` 静态铁闸入 CI + `v3-ci.yml` → `ci.yml` |
| `41feb75e` | 台账 SHA 回填 + reviewer `r1` 遗留清单落盘 |
| `062a3882` | `L0` 单消息模型落刀（`Message`/`ContentPart` 单点权威 + `SCHEMA_VERSION 21`） |
| `bf33a6b3` | `P9-1` `HS-02`（4 例） |
| `f3591ba4` | `P9-1` `HS-04`（5 例） |
| `04b47521` | `P9-1` 台账回填 |
| `2c32efcd` | `P9-3` `HS-05` 跨仓联动脚本 |
| `f214d583` | `P9-2` `HS-03` ①②③ + 修复 `M0` 引入的大输出终态丢失真缺陷 |
| `75e6b41e` | `P9-2` `HS-03` ④ + 按 600 行预算拆分子模块 |
| `ee1cfdf5` | `P9-2` `HS-06` + `ci.yml` 按模块接入 + 台账回填 |
| `11e27a69` | `P9-3` 版本位 `4.14.0 → 4.15.0` |
| `b74d94e6` | `P9-2` 台账行精确 SHA 回填 |

---

## 二、六维硬标准（`HS-01`–`HS-06`）机器实测

> 口径：下列数字全部由**本报告起草会话在 `v415` 工作树实跑**得出，不抄上游自报；每节标注复跑命令与日志落点（`/tmp/v415_accept/*.log`，宿主机临时目录，不随仓提交）。

### 二.1 `HS-01` 反腐结构静态铁闸 —— 10 门全绿

`bash scripts/hard-standard-static.sh --base main` → **`HS-01 ALL GREEN` / 失败门数 = 0**，逐门机器输出：

| 门 | 实测 |
|---|---|
| gate-1 | 22 个已合并/删除 crate 目录全部不存在；活跃 crate 数 = **18**（`<= 18`）；幽灵 crate 引用 0；`ts-rs` 化石 0 |
| gate-2 | 非排除 crate 零 V2 栈字面量；协议/传输/`v3_server`/`v3` 客户端零 JSON 与 V2 逃生词；ALPN `b"qaqh-ringing/3"` 在位；`cargo tree` 依赖纯净 |
| gate-3 | 同步跳床/幽灵中转 0；`Mutex<AgentRegistry>` 0；`qaqh-llm` 唯一 `Message` 定义；`qaqh-llm` 零 `serde(alias)` 兼容墙 |
| gate-4 | 核心 DTO 全仓唯一定义（13 符号 `count == 1`） |
| gate-5 | `turn_engine/` 树干防膨胀：非测试 **960 行**、单文件最大 **385 行**、`LoopEffect` **9 变体**（`<= 9`）、零业务禁词、零反向引用、`qaqh-engine` lib 零公开 `agent` 目录导出 |
| gate-6 | 生产零未登记 `thread::sleep` 轮询 |
| gate-7 | `ADR-0055` 注释清剿零例外 |
| gate-8 | `replay_ring` 零 `serde_json`；`tool_hosts` 零无界内存 blob store；blob store 容量 `<= 16 MiB`；`global_allocator` 仅限 daemon 入口与独立分配器测试；daemon 零裸 `Runtime::new()`；`READ_POOL_CAPACITY == 2` |
| gate-9 | 7 处 `forbid(unsafe_code)` 守卫在位 |
| gate-10 | 上帝文件零净增 / 新文件 `< 600` 行 / `#[ignore]` 与 `#[allow(dead_code)]` 只减不增 |

### 二.2 `HS-02` E2E 协议保真与流式真增量 —— 4 / 4

`cargo test -p qaqh-daemon --bin qaqh-daemon hard_standard::e2e:: -- --test-threads=1` → **4 passed / 0 failed / 2.00s**

- `hs02_streaming_chinese_deltas_concat_equals_final_verbatim` ✅
- `hs02_structured_tool_artifact_and_sanitized_failure_verbatim` ✅
- `hs02_delete_session_delivers_session_removed_under_50ms` ✅
- `hs02_idle_unload_and_cold_reload_preserves_timeline_and_order` ✅

全链路为真实 `QaqhService → RealBackend → V3Server → 本地 UDS → V3Client`，供应商为本地 tokio TCP mock（HTTP/1.1 + SSE）。逐例判定细则见 [P9-1 台账行](V4_15_EXECUTION_PLAN.md) §五。

### 二.3 `HS-03` 并发 / 32 MiB 泄洪 / 100h 加速老化 / 工具波次 —— 4 例全绿但 ② 不稳

> **注意（权威脚本口径缺陷，已登记）**：[P9-3 spec](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 第 4 步只写 `hard_standard::concurrency::` 一个过滤器，而 `P9-2` 已按 600 行预算把用例拆到 `hard_standard::{concurrency,flood,aging,batch}` 四个模块——该过滤器**只命中 `concurrency.rs` 的 `L-01` 一例**。本报告按实际四模块逐条复跑，并另跑 `hard_standard::` 全集做交叉验证。Reviewer 复跑时请显式补齐 `hard_standard::flood::` / `hard_standard::aging::` / `hard_standard::batch::` 三道。

**① `L-01` 每根零停摆（`hard_standard::concurrency::`，1 passed / 0.49s）**

Root A 树锁被持 `300ms` 期间对 Root B 走真实 UDS 线上探针，5 轮采样：

| 轮次 | `session.list` | `session.create` | `Sys/Health` |
|---|---|---|---|
| 预热（无停摆） | 3.486 ms | 15.353 ms | 1.891 ms |
| round 0 | 3.235 ms | 17.417 ms | 2.280 ms |
| round 1 | 4.031 ms | 16.566 ms | 1.988 ms |
| round 2 | 3.382 ms | 14.952 ms | 1.802 ms |
| round 3 | 3.723 ms | 16.514 ms | 2.080 ms |
| round 4 | 4.330 ms | 16.567 ms | 1.760 ms |

判据：`session.list` / `Sys/Health` **绝对红线 `< 20ms`**（最差 4.330 ms / 2.280 ms，余量充足）；`session.create` 因「建树 + 工具面构建」固有开销不适用绝对预算，改用**停摆增量**口径（停摆最差 17.417 ms − 基线 15.353 ms = **2.06 ms** `< 20ms`）。反证：被树锁拖住的 `resume_session` 在窗口内 `is_finished() == false`（证明停摆真实存在，探针不是空转）。

**② 32 MiB exec 泄洪（`hard_standard::flood::`）**

单进程隔离复跑 6 次全部绿，模型面与磁盘真值逐次一致：

| 观测项 | 真值 |
|---|---|
| 模型面字节数 | **1568 B**（预算 `MODEL_FACE_BUDGET_BYTES = 65536 B`） |
| 泄洪通告 | 含 `[exec 模型面泄洪 · ADR-0035]` 与 `路径: ` 外置引用 |
| 外置日志 | **33554432 B 逐字节等于** `HS03-32MIB-FLOOD-PATTERN\n` 重复原文（64 KiB 分块全量比对） |
| 线缆帧 | `ExecOutputDelta` 8–11 帧，水位 `33554432 B` |
| `RssAnon+VmSwap` 净增 | **103.7 / 104.8 / 104.9 / 112.3 / 116.1 / 124.2 MiB**（上限 128 MiB） |

**⚠️ 不稳定证据（本棒新发现，宪法 #13 必须登记）**：把 `qaqh-daemon` 全体用例放进**同一进程** `--test-threads=1` 复跑时，该例 4 次中红 2 次：

- 第 1 次（`hard_standard::` 全集同进程）：**绿**，`114.1 MiB`
- 第 2 次（daemon 整包 120 例）：**红**（`119 passed; 1 failed`）
- 第 3 次（daemon 整包）：绿
- 第 4 次（daemon 整包）：绿
- 第 5 次（daemon 整包）：**红** —— `panicked at crates/qaqh-daemon/src/hard_standard/flood.rs:175:5: 32 MiB 洪峰净增匿名内存 149970944 B 越过 134217728 B 上限`

失败点唯一：`flood.rs:175` 的 `delta < RSS_NET_MAX_BYTES` 断言；模型面 / 日志逐字节 / 帧数 / 通告路径四项**从未失败**。机理判断（**未做插桩证实，属推断**）：`cfg(test)` 构建不注册 `mimalloc`（见 §六 遗留 #1），整包同进程先跑 100+ 例后 glibc 堆已碎片化，32 MiB 洪峰开辟新 arena/mmap 而非复用空闲块，导致进程级 `RssAnon+VmSwap` 的「净增」混入与本次洪峰无关的分配器噪声（约 +20~30 MiB）。**该判断未经 `mallinfo`/`mi_stats` 插桩证明**，故不据此降低红线，也不据此判定产品回归。

**②-b 定因与收口（2026-12-02 · 所有者裁定后执行，提交 `155964e1`）**

新增 `crates/qaqh-daemon/src/hard_standard/probe.rs`（154 行）做 `/proc/self/status` + `/proc/self/maps` 三点采样（基线 / 20 ms 周期峰值 / 收口），同一用例隔离态实测：

| 口径 | 峰值 retained | 净增 delta | `anon_va` 增量 |
|---|---|---|---|
| 保留全部帧（旧 `drain_turn`） | `109.4 MiB` | `103.8 MiB` | `+75.7 MiB` |
| 边收边弃（新 `drain_turn_census`） | `65.6 MiB` | `60.1 MiB` | `+9.7 MiB` |

结论三条：⑴ **峰值 ≈ 收口值**（`109.4` vs `109.5`），不存在瞬时尖峰，不是泄漏；⑵ `ExecOutputDelta` 实测 11–14 帧、文本合计 **32.0 MiB**，旧实现把这 32 MiB 全压进 `Vec<SessionEventFrame>`，两侧差值 `32.4 MiB` 与之吻合；⑶ 剩余约 60 MiB 是 pipe / `Capture` / postcard / 解码的真实 churn。修复只改 gate 的聚合方式（`Census` 累加帧数 / 水位 / 文本字节，逐帧 drop），断言全部保留、红线 `128 MiB` 未动；**未采用**「`cfg(test)` 对齐 `mimalloc`」——数据表明峰值与 fragment 无关且已在预算内，而 `M1` 已记录 mimalloc 在 `cfg(test)` 会把 `guard_02` PTY 回显 P99 顶到 `17.7–25.1 ms`（超 `16.6 ms` 红线），风险大于收益，已否决并留痕。验收：整包同进程 `--test-threads=1` **连跑 3 次 `120 passed / 0 failed`**（`67.74 s` / `68.01 s` / `67.55 s`）。

**③ 100h 加速老化（`hard_standard::aging::`，1 passed）**

20 会话 × **1,000 次**短命 exec（正常 / 40 ms 超时 / 取消三类混跑，`round%8==0` 走 PTY）+ **50,000 帧**真实事件（`AnswerDelta` 16k / `ToolCallUpdated` 24k / `ExecSessionUpdated` 6k / `TimelineAppended` 4k，后者经真实 `append_block` 批量落库再发帧）+ 64 × 512 KiB `DiskArtifactBlobStore` 外置：

| 指标 | 实测（两次独立复跑） | 红线 |
|---|---|---|
| round200 驻留 | `59.5 MiB` | — |
| round1000 驻留 | `60.2 MiB` | — |
| 峰值 | **`60.2 MiB`** | `< 90 MiB` ✅ |
| 后 800 轮斜率 | **`0.71` / `0.77 MiB`** | `< 12 MiB` ✅ |
| `/dev/ptmx` 净增 | **0** | `== 0` ✅ |
| 墙钟 | `33.93 s` / `34.18 s` | 设计目标 `10–25 s`（见 §五 偏离 ⑶） |
| 卸载后 | 活跃根 = 0、无订阅者 `SessionOwner` = 0、exec 终态记录 = 0 | 全 0 ✅ |

**④ 并发工具波次（`hard_standard::batch::`，1 passed / 4.13s）**

| 观测项 | 实测 | 判据 |
|---|---|---|
| 只读单 `grep` 回合 | `978.9 ms` | — |
| 双 `grep` 同波次 | `858.2 ms` | `< 1.5×` 单读 ✅（串行实现必 `> 2×`） |
| 写工具单写 | `420.4 ms` | — |
| 双写 | `734.5 ms` | 须多 `>= 100 ms` ✅ |
| 写失败短路 | 后续工具落 `[SKIPPED] skipped after write/exclusive failure in call call-short-circuit-0`，`batch-after-failure.txt` 零落盘 | ✅ |
| `CancelTurn` 打断 tty exec | 尾随 `write` 零落盘、`/dev/ptmx` `0 → 0` | ✅ |

**全集交叉验证**：`hard_standard::`（13 例同进程 `--test-threads=1`）→ **13 passed / 0 failed / 44.91 s**。

### 二.4 `HS-04` 故障注入 Fail-Closed —— 5 / 5

`cargo test -p qaqh-daemon --bin qaqh-daemon hard_standard::faults:: -- --test-threads=1` → **5 passed / 0 failed / 3.19s**

- `hs04_sqlite_rejects_legacy_n_minus_1_and_future_schema_fail_closed` ✅（`schema = 13` / `20` / `999` 三档全 `UnsupportedSchema`，拒后库内版本原样不变）
- `hs04_handshake_rejects_protocol_rev_and_fingerprint_mismatch` ✅（`rev±1` → `RevMismatch`；指纹篡改 1 字节 → `FingerprintMismatch`；**正版握手被接受**，防「一律拒绝」假绿）
- `hs04_disconnect_keeps_inflight_exec_alive_and_reconnect_replays_idempotently` ✅
- `hs04_security_and_runtime_faults_fail_closed_without_zombie_running` ✅
- `hs04_lifecycle_hook_blocked_fails_closed_without_zombie_running` ✅

### 二.5 `HS-05` 双仓 GPUI 联动 —— ✅ 4 / 4 全绿

`scripts/hard-standard-gpui-bridge.sh` 已落地（`2c32efcd`），支持 `QAQH_BACKEND_DIR` / `QAQH_GPUI_DIR` / `QAQH_GPUI_TARGET_DIR` / `QAQH_BRIDGE_JOBS` 覆盖，内含 4 道硬检查。**本报告于 2026-12-02 亲自复跑（`QAQH_BRIDGE_JOBS=1` / `RUST_TEST_THREADS=1`）**：

| 道 | 内容 | 实测 |
|---|---|---|
| 1 | `check-capabilities.py`（`protocol_rev >= 5`、12 域、零旧 crate 幽灵引用） | ✅ PASS |
| 2 | 前端 workspace `cargo check --locked` | ✅ `Finished dev profile`（`-D warnings` 零告警） |
| 3 | `-p qaqh-gpui-wire -p qaqh-gpui-render -p qaqh-gpui-session` | ✅ **39 passed / 0 failed**（session `33` / wire `3` / render `3`） |
| 4 | 真实跨进程握手烟测（独立临时 `QAQH_DATA_DIR`） | ✅ `running uptime_ms=86 peers=1` → 优雅停机零残留 |

被测前端分支：`perf/v4.15-gpui-memory-and-render @ 1f42e72`（worktree `../qaqh-gpui-wt-v4.15`），基线 `main @ b11c4d8`（`git merge-base --is-ancestor` 已验证），`git diff --stat main` = **25 文件 `+2015 / −623`**。`M2`/`M3` 的红→绿证据（前端切片自报，本报告仅核验用例名存在）：`tool_call_terminal_clears_output_tail`（残留 100 → 0）、`long_running_session_enforces_o1_sliding_window`（5000 → ≤700）、`shared_blob_cache_enforces_16mib_byte_cap_without_cloning_per_store`（40 MiB → ≤16 MiB 且 `Arc::ptr_eq`）、`highlight_cache_caps_bytes_and_lazy_loads_grammars`（预载 7 → 1 套、≤4 MiB）、`streaming_deltas_never_touch_projection`（500/500 连坐 → **0/500**，并校验 `ActivityChanged`/`TurnFinished`/`SessionRemoved` 仍判真以防「恒 false」作弊）、`scroll_frames_at_bottom_never_change_overlay_state`（100 帧 → 0 次状态变更）、`sealed_markdown_split_cache_runs_once_per_document`（10 次查询 → 1 次切分）。

> **未验（前端切片自报，本报告未独立复现）**：无图形会话，**未做真实窗口帧级重绘计数**；`ComposerDock` 只隔离打字/模式切换，粘贴附件仍会写脏 `SessionStore`（M3 §2.3.2 未达成）；M3 §2.4 侧栏 `uniform_list`（规格标注可选）未做；单条 > 16 MiB blob 不驻留。

前端 `Cargo.toml` 的 4 条后端 path 仍回指 `../qaqh-backend/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`（**指向主仓，不是 `v415` worktree**）；本次复跑用 `QAQH_BACKEND_DIR` 显式覆盖。

### 二.6 `HS-06` PTC / Teammate 准入 —— 2 / 2

`cargo test -p qaqh-engine --test hard_standard_extensibility` → **2 passed / 0 failed / 0.12s**

- `hs06_external_async_tool_plugs_in_zero_touch_to_turn_engine` ✅ —— 外部（仅依赖 `qaqh_tool_core` 公开面）定义的读/写 `AsyncTool`，经 `SpawnInput::for_session` + `input.extra_v2_tools` + `assemble` **零改 `turn_engine/`** 进入 `loop.tool_catalog(...)`（与内置 `read` 共存），`ToolDispatcher::dispatch` 产出自定义产物并 `project_v3_view` 投影，`project_v3_failure` 保外部错误码，含 `Send + Sync` 静态断言。
- `hs06_teammate_peer_symmetry_for_arbitrary_non_root_session_id` ✅ —— 两个任意非 root `SessionId`（`01JHS06TEAMMATEALPHA00000` / `01JHS06TEAMMATEBETA000000`）各自独立 `SessionOwner`，`InternalSessionCommand::SendInput` 双向 `Ok` 且用户输入真实落进 `blocks`，`set_successor_hook` 可注入且未交接时零调用。

### 二.7 编译与存量回归

| 命令 | 结果 |
|---|---|
| `RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` | **rc = 0，零告警** |
| `cargo check --locked -j2 --workspace --all-targets` | **rc = 0**，仅 5 条**存量** test-only `dead_code`（`qaqh-tools` lib test 3 + `qaqh-subagent` lib test 2），无一条来自本版本改动 |
| `cargo test -p qaqh-engine --test cross_root_isolation` | **1 passed / 0.32 s** |
| `cargo test -p qaqh-engine --lib shell_lock_tests -- --test-threads=1` | **1 passed / 0.16 s** |
| `cargo test -p qaqh-daemon --bin qaqh-daemon v3_server::invariants:: -- --test-threads=1` | **18 passed / 0 failed / 20.11 s**（含 `guard_02_..._iroh`，本次绿——该项历史上负载敏感，见 §七） |
| `cargo test -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1` | 4 次复跑：`120/0`、`120/0`、`119/1`、`119/1`（**唯一红均为 §二.3 ② 的 RSS 断言**） |
| `cargo test --locked -j2 --no-fail-fast -p <17 crate>`（P9-3 §2 第 5 步 17-crate 矩阵） | **1776 passed / 1 failed / 4 ignored**；唯一红为 §七.2 的环境前提红 `linux_exec_child_raises_oom_score_adj_without_root`（宿主继承 `oom_score_adj = 600`，测试自身断言「前提必须低于护栏窗口下限」不成立） |
| `qaqh-llm -- --list` / `qaqh-engine --lib -- --list` | **413** / **183**（spec 下限 `>= 412` / `>= 169`） |

---

## 三、Phase A 收债实测（`M0`–`M3` + `L0`）

### 三.1 `M0` 后端内存 P0 止血（`2265347a`）

- 20 条 PTY 终态 `/dev/ptmx` 增量 `40 → 0`，`Capture` 内部缓冲 `→ 0`（`qaqh-tools` 守卫用例 `exec_finalize_immediately_releases_pty_fds_and_capture_memory`）。
- `replay_ring` 200 × 32 KiB 帧驻留 `<= 2 MiB`（`REPLAY_BYTE_CAP` 回退 4 MiB 即红）。
- 空树根 actor 摘除 + 在线订阅者 owner 保留、退订后下一轮回收（`idle_unload_evicts_empty_root_actor_and_preserves_subscribed_owner`）。
- 生产 `McpCallTool` 改内容寻址 `DiskArtifactBlobStore`，`resident_bytes() == 0`，`MAX_BLOB_STORE_BYTES = 16 MiB`。
- **本棒实测**：`HS-03` ③ 的 `/dev/ptmx` 净增 **0**（1,000 次 exec 后）即该项的端到端硬证据。
- `manager.rs` 生产净行数 `1595 → 1568`。
- **未验**：`M0` 第 ④ 条「经 `McpCallTool` 的 32 MiB 端到端驻留测量」仍未做（§八）。

### 三.2 `M1` 分配器 / 线程 / SQLite（`0a915be2`）

- `mimalloc 0.1.52`（`libmimalloc-sys 0.1.49`）入 `[workspace.dependencies]`，全局分配器**仅注册于生产 `qaqh-daemon`**（`nm` 命中 `mi_malloc`）。
- `build_daemon_runtime()` = `worker_threads clamp(2..=4)` / `max_blocking_threads(16)` / `keep_alive 15s`；`qaqh-client` `2 worker / 4 blocking`；`status`/`stop`/`todo` 改 `current_thread`。
- SQLite `READ_POOL_CAPACITY 4 → 2`、`PRAGMA cache_size = -1024`、60s 巡检 `PRAGMA shrink_memory`。
- **本棒实测**：`HS-01` gate-8 三条静态断言（`READ_POOL_CAPACITY == 2`、blob `<= 16 MiB`、`global_allocator` 仅限 daemon 入口）全绿。
- **偏离（已登记）**：`#[global_allocator]` 对 `cfg(test)` 构建关闭——`mimalloc` 默认 `purge_delay` 的后台 purge 与 `guard_02` 的 40k 帧洪峰竞争，实测把 PTY 回显 P99 从 ~7 ms 抬到 `17.7–25.1 ms`（超 `16.6 ms` 红线）；debug 测试进程保留 glibc，生产二进制仍全局启用。**该偏离与 §二.3 ② 的不稳定直接相关**（测试与生产分配器不同源）。

### 三.3 `L0` `qaqh-llm` 单消息模型（`062a3882`，设计冻结 `3c3de8b6`）

- 新增 `crates/qaqh-llm/src/model.rs`（375 行，`Role` / `ReasoningKind` / `ServerItem` / `ContentPart` / `Message` 单点导出），物理删除 `message.rs` 与 `types.rs` 双套 `Message`/`ContentBlock`/`Part`/`ToolResult`/... （`types.rs` 1181 → 747 行）。
- `SCHEMA_VERSION 20 → 21` 纯血新格式，旧库 `UnsupportedSchema` Fail-Closed 拒绝打开，**零 `#[serde(alias)]` / 双写 / `migrate-on-read`**。
- 四端点（Responses / Messages / Chat / Gemini）改为就地投影 `ContentPart::ToolResult`。
- **本棒实测**：`HS-01` gate-3「`qaqh-llm` 唯一 `Message` 定义」+「零 `serde(alias)` 兼容墙」双绿；`qaqh-llm -- --list` = **413**（`>= 412`）；`HS-04` ① 的 `schema = 20` 旧库拒绝行为由 `hard_standard::faults::` 复核绿。
- 收口 [ADR-0058](../adr/0058-v4-14-crate-consolidation-qaqh-llm-and-types-demolition.md) §六.4 / §八.7 ①，状态见 [ADR-0060](../adr/0060-qaqh-llm-unified-message-model.md)。

### 三.4 `M2` / `M3` 前端 —— ✅ 已落分支，待合入

`../qaqh-gpui` 的 6 个在途 WIP 已按所有者指示归档为 `main @ b11c4d8`（逐字节原样，未经编译验证）；`M2`/`M3` 在其上落于 `perf/v4.15-gpui-memory-and-render @ 1f42e72`（`git merge-base` 验证 `b11c4d8` 为祖先，变基零冲突）。净行数相对变基后基线：`timeline.rs` **−84**、`store.rs` **−130**（两者负增长达成），`sidebar.rs` −3，其余新增模块均 `< 450` 行。`HS-05` 四道门禁见 §二.5。

> **仍属未验**：`100h < 300 MiB` 契约的**整机联调**（前后端同进程/同机长跑）本报告未做；前端侧只有单测级指标（滑窗、`BlobCache`、分类器零连坐），**没有窗口级实测 RSS 曲线**。合入后须由所有者或 Reviewer 在真窗口复跑一次长时观测。

---

## 四、协议与结构不变量真值

| 不变量 | 真值 | 取证方式 |
|---|---|---|
| `PROTOCOL_REV` | **`5`** | `crates/qaqh-protocol/protocol_rev.txt`；`build.rs` 产物 `contract.rs` 交叉核对 |
| `PROTOCOL_FINGERPRINT`（hex） | **`e635ee738aa2f29af17ae826d5c3a3c1aef4ee7b9a8e7ab0f9c7c3b9f059cb4d`** | 抽样 **10 个** `target/debug/build/qaqh-protocol-*/out/contract.rs`，逐字节一致、零漂移 |
| 活跃 crate 数 | **18** | `HS-01` gate-1 输出（`cargo metadata`） |
| `SCHEMA_VERSION` | **`21`** | `crates/qaqh-session/src/db/schema.rs:6` |
| `turn_engine/` 非测试行数 | **960** 行（单文件最大 **385** 行） | `HS-01` gate-5 |
| `LoopEffect` 变体数 | **9**（`<= 9`） | `HS-01` gate-5 |
| `TurnEngine` 字段数 | **6**（`session_id` / `sm` / `effects_tx` / `driver` / `draining` / `last_activity_ms`） | `crates/qaqh-engine/src/turn_engine/engine.rs:19-26` |
| 版本位 | **`4.15.0`** | 根 `Cargo.toml` `[workspace.package] version`；`Cargo.lock` 仅 17 个本仓 crate 版本号变更（17 增 17 删），**第三方零漂移** |

---

## 五、偏离清单（逐条转述，均已实测留痕）

| # | 偏离 / 发现 | 处置 |
|---|---|---|
| ⑴ | `M0`（`2265347a`）引入的 `Capture::release_after_finalize` 在 `wait_for_call` 取终态结果**之前**清空 `model_pending` → 大输出 exec 的终态结果随机丢失（压测 6 次红 2 次：模型面只剩 `[truncated: 33292288 bytes omitted]` 且无泄洪通告、无路径） | **已修**（`f214d583`，红→绿；终态释放只清 transcript/preview/decoder，未投递的模型面读数在首次消费时释放）。修复后 6/6 绿，`qaqh-tools` 的 `M0` 守卫仍绿 |
| ⑵ | `L-01` 规格的 `session.create` **绝对 20 ms 预算不成立**（建树 + 工具面构建固有 13.7–26.1 ms） | 改「**停摆增量 < 20 ms**」口径，并保留反证（被拖住的 `resume_session` 窗口内未收口）。见 §二.3 ① |
| ⑶ | 老化例墙钟实测 **33.9–34.5 s**，超设计目标 `10–25 s` | 根因 `PROCESS_WATCH_INTERVAL = 100 ms` 退出巡检（4 组并发下 1,000 次 ≈ 29 s）。**全部阈值达成**，不属 §6 停机项；已在 `V4_13_1_MEMORY_AND_RENDER_PLAN.md` §五 登记 |
| ⑷ | `capture.resident_bytes()` 是 `#[cfg(test)]`，跨 crate 不可达 | Capture 残余改以「终态 list 全 terminal + `shutdown_session` 后 list 为空」为口径；字面字节归零由 `qaqh-tools` `M0` 单测覆盖 |
| ⑸ | `InteractionBroker` 为 `pub(crate)`、`TurnDirective::TerminateTurn { sealed }` 仅内置 `handoff` 产生（`ControlPlaneKind` 封闭枚举） | **交互槽跨会话零串扰仍未验**（§八） |
| ⑹ | 32 MiB 用例的模型面泄洪触发依赖显式 `max_output_chars: 200000`（默认 32000 只交付 64000 B，累计预算下第二帧才触发泄洪） | 用例显式传参，**产品默认路径是否应触发泄洪未裁决** |
| ⑺ | **`ExecOutputDelta.spilled` 线缆上恒为 `false`**（pump 未接线，与模型面泄洪闸是两套状态） | **产品待收口项**，未修 |
| ⑻ | 老化阈值口径由「5,000 次 exec + 稳态 `< 60 MiB`」改为「`>= 1,000` 次 + 峰值 `< 90 MiB` + 斜率 `< 12 MiB`」 | `V4_13_1_MEMORY_AND_RENDER_PLAN.md` §五 已登记「以 `P9-2` 规格为最新真源」 |
| ⑼ | `L0` 唯一未达标门项：`L0` 规格 §5 第 2 条 `test -z "$(git diff main -- crates/qaqh-protocol/)"` 在本分支**不为空** | `crates/qaqh-protocol/src/{ids,tool_mode}.rs` 各删 1 行**行内注释**，来源 `d66a72a7`（`P9-0` 按 ADR-0055 清剿注释），**不是 L0 的改动**；`PROTOCOL_REV`/指纹零漂移、`HS-01` gate-2 / gate-4 全绿。**处置二选一**：本报告显式登记这 2 行注释删除，或由所有者裁定把 `P9-0` 注释清理拆成独立提交 |
| ⑽ | 权威脚本 `P9-3` §2 第 4 步过滤器与 `P9-2` 四模块拆分**不匹配** | 本报告按四模块逐条复跑并登记；Reviewer 复跑须补 `flood`/`aging`/`batch` 三道（§二.3 抬头） |
| ⑾ | `HS-03` ② 的 RSS 门在整包同进程下不稳定（`149,970,944 B`） | **已收口（`155964e1`）**：定因为测试装置自身 `32.0 MiB` 帧副本，gate 改边收边弃 + 聚合计数，红线未动，整包连跑 3 次全绿。详见 §二.3 ②-b 与 §十.1 |
| ⑿ | `git worktree` 落在受管 `.qaqh/worktree/v415`（工具约束）而非蓝图写的 `../qaqh-wt-v4.15` | 已登记；脚本全部支持 `QAQH_BACKEND_DIR` 覆盖 |
| ⒀ | `M1` 的 `#[global_allocator]` 对 `cfg(test)` 关闭 | 已登记；与 `B2` 相关（测试与生产分配器不同源） |
| ⒁ | **`ADR-0057` 状态文字未按 spec 原样照抄**：P9-3 spec §1.4 要求写 `已采纳并实施（M0–M3 与 HS-03 老化门禁落地于 v4.15…）` | 实际写为 **`已采纳并部分实施（后端 M0/M1 与 HS-03 100h 老化门禁已于 v4.15 落地；前端 M2/M3 未实施…）`**。理由：`M2`/`M3` 确实未实施，照抄 spec 措辞会构成宪法 #13 禁止的虚假完工声明；此项**等待所有者/Reviewer 追认或纠正** |
| ⒂ | 本报告为**起草方自证**，非 Reviewer 裁决 | 报告内所有数字均附复跑命令与日志落点，便于 Reviewer 逐条独立复现；`GO` 与合入动作**本棒一律未执行**（自审自合禁止） |
| ⒃ | **`mallinfo2` 插桩不可用**：workspace lint `undocumented_unsafe_blocks = "deny"`（每个 `unsafe` 必须有 `SAFETY` 注释）× `HS-01 gate-7`（`crates/**/src/**` 零注释）= 互斥 | 改用 `/proc/self/status` + `/proc/self/maps` 采样（`probe.rs`）。若后续需要分配器内视（`uordblks` / `arena`），须先由所有者裁决这两条规则的优先序，或把 FFI 收口到单独 crate |

---

## 六、接力 reviewer `r1` 遗留 10 条（**均未闭环**，如实列出，不得视为已修）

> 原文见 [V4_15_EXECUTION_PLAN.md](V4_15_EXECUTION_PLAN.md) §五.1。本节仅转述，**不声称任何一条已修**。

| # | 遗留项 | 位置 | 影响 |
|---|---|---|---|
| 1 | `#[global_allocator]` 对 `cfg(test)` 关闭，CI 的 `guard_02` 量的是 glibc 而非生产 `mimalloc`；未在产线设置 `mi_option_purge_delay`（`forbid(unsafe_code)` 拦住 FFI） | `crates/qaqh-daemon/src/main.rs` | 生产分配器行为在 CI 无延迟回归覆盖 |
| 2 | `ProcessControl::Closed` 对 `try_wait` 返回 `Ok(None)`、对 `interrupt`/`kill_group` 返回 `Ok(())`（哨兵值） | `crates/qaqh-tools/src/process/exec_session/manager.rs` | 语义偏软，非规格要求的明确终态错误 |
| 3 | 空闲卸载后 `ServerState.sessions` 壳未移除（仅日志） | `crates/qaqh-daemon/src/server.rs:60` | 惰性注册的 `SessionRuntime` 在自身空闲卸载后仍常驻 |
| 4 | 磁盘 artifact 存储按 mtime LRU 淘汰且无引用计数，可能在会话内删掉已下发的 blob；`make_room` 每次 `put()` 全树 `read_dir` + `stat` | `crates/qaqh-tool-core/src/v2/artifact_disk.rs` | `resource_missing` 风险 + 工具热路径开销 |
| 5 | 删启动期 `sync_sessions()` 后，`skills_catalog`/`evict_device` 依赖 `state.sessions()` 全量扫描的路径在重启后为空 | `crates/qaqh-daemon/src/v3_bridge/session.rs:362`、`config_account.rs:585` | 重启后非 owner 设备可能被误判 `denied` |
| 6 | 空树摘除只查 `instances.is_empty()`，未校验「无在飞子任务」；`try_send(RootMsg::Shutdown)` 可能因通道满被丢弃而根已 `detach` | `crates/qaqh-engine/src/actors/directory_sweeps.rs:232-245` | `shutdown_tree()` 可能不执行，`tool_hosts` 强引用环未断 |
| 7 | 有订阅者被保留的 `SessionOwner` 仅在整棵树清空时才再回收 | `crates/qaqh-engine/src/registry/lifecycle.rs:139` | 树内有活跃兄弟会话时该 owner 长期滞留 |
| 8 | 60s 巡检无条件执行 `PRAGMA shrink_memory`（规格要求「系统空闲时」） | `crates/qaqh-daemon/src/server.rs:87-96` | 忙时每 60s 清掉刚封顶的页缓存 |
| 9 | `v3_server/blob_store.rs` 淘汰循环在 `order` 为空时 `break`，单个 `> 16 MiB` blob 仍可插入 | `crates/qaqh-daemon/src/v3_server/blob_store.rs:42-43` | 预算失效开放口 |
| 10 | `release_freed_heap_memory()` 永久 no-op（`mi_collect` 在 `libmimalloc-sys` 可用，但引擎禁 unsafe） | `crates/qaqh-engine/src/service/common.rs` | `service.rs` 两处钩子空转 |

---

## 七、环境既有红 / 负载敏感项（不得计为本次改动引入）

1. **`v3_server::invariants::guard_02_backpressure_isolation_with_quantified_latency_iroh`**：历史上多次因本机 `PTY 回显 P99 18.7–20.9 ms > 16.6 ms` 红线而红（已用父提交 `2c32efcd` 版 `capture.rs` 复现证明与 `P9-2` 改动无关）。**本报告复跑该 target 18/18 全绿**（宿主机负载较低时），故判定为**负载敏感项**而非产品回归，但**不保证每次复跑必绿**。
2. **`qaqh-tools --lib linux_exec_child_raises_oom_score_adj_without_root`**：宿主继承 `oom_score_adj = 600`，测试前提（低于护栏窗口下限）不成立 → 必红，与本版本改动无关（父提交同红）。本轮 `qaqh-tools` 矩阵用例中该项按既有口径计红。
3. **`HS-03` ② RSS 门**：见 §二.3 ② / 硬阻断 `B2`（这是**本版本引入的门禁本身**不稳定，不计入环境红，必须由 Reviewer 或所有者裁定）。

---

## 八、宪法 #13 未验范围诚实清单

1. **前端只有单测级证据**：`HS-05` 四道已全绿（§二.5），但 `100h < 300 MiB` 契约的前端一半**没有窗口级实测 RSS 曲线**，也**没有真窗口人工目视**；M3「零连坐重绘」的证据是生产分类器单测 + 结构门禁，不是帧级计数（无图形会话）。
2. **Windows 分支未验**：`ProcessControl::Closed`、Pipe 路径仅经 `cfg` 裁剪与交叉 `check` 推断，**未在 Windows 实机运行**。
3. **`.github/workflows/ci.yml` 未在真实 GitHub Actions 跑过**：本地仅核验「零 `continue-on-error: true`、零 `paths-ignore`」（`! rg -n 'continue-on-error:\s*true|paths-ignore' .github/workflows/ci.yml` 通过）。
4. **四端点真实网络往返未跑**：Responses / Messages / Chat / Gemini 的 wire 语义仅由窄测与本地 mock 覆盖。
5. **真实升级演练未做**：`schema = 21` 对旧库的拒绝行为由 `HS-04` ① 的单测覆盖，**未做真机旧库升级/回滚演练**。
6. **`M0` 第 ④ 条未做**：「经 `McpCallTool` 的 32 MiB 端到端驻留测量」仍未实施；`HS-02` ② 的 MCP `with_cause` 端到端链路仍未验（生产侧唯一注入点在 MCP 网关，本版本未拉起真实 MCP 子进程）。
7. **`HS-06` ② 的交互槽跨会话零串扰未验**（`InteractionBroker` 为 `pub(crate)` 不可达；`TurnDirective::TerminateTurn` 无法由外部工具铸造）。
8. **`PROTOCOL_FINGERPRINT` 仅在 `debug` target 抽样核对**，未在 `release` 构建复核。
9. **`HS-03` ② 已定因收口（§二.3 ②-b）**，但**分配器内视仍未采集**（`mallinfo2` / `mi_stats` 因 §五 ⒃ 的规则互斥不可用）：残余约 `60 MiB` churn 的「在用堆 vs 未归还 arena」切分**未验**，仅有 `/proc` 级佐证（`anon_va` 仅 +`9.7 MiB` 而 `RssAnon` +`60.1 MiB`，指向真实触碰而非 arena 预留）。
10. **`M4 Part B/C`（`gpui-fast` A/B + 上游 `SvgRenderer` 字体懒加载）**维持延至 `27.0` 稳定期，本次未碰。
11. **前端 `../qaqh-gpui/Cargo.lock` 未同步**：后端 path 依赖版本位已升到 `4.15.0`，前端锁文件仍对应 `4.14.0`（本次仅因 `M2` 引入 `mimalloc`/`libmimalloc-sys` 而 `+19` 行），须随后端合入重新生成（见 §九.1）。
12. **双仓合入与合入后闭环未做**：`--no-ff` 合入、合入后对正式 `../qaqh-gpui` 目录复跑 `HS-05`、以及清理 `qaqh-gpui-wt-v4.15` 均**未执行**（须在 Reviewer 签 `GO` 之后）。

---

## 九、签发裁定与下一步（交 Reviewer）

**本报告结论：机器验收面已具备 `GO` 条件，但 `GO` 不在本报告内。** 后端证据见 §二/§三/§四，前端证据见 §二.5；剩余动作全部属于 Reviewer 与合入序列：

1. **`B1`（前端线）—— 已收口**：`M2`/`M3` 落于 `perf/v4.15-gpui-memory-and-render @ 1f42e72`，`HS-05` 四道本报告复跑 **4/4 全绿**。**遗留动作**：合入后须同步 `../qaqh-gpui/Cargo.lock`——后端 path 依赖版本位已由 `4.14.0` 升到 `4.15.0`（`11e27a69`），前端锁文件必须随后端合入重新生成（P9-3 spec §1.2）；当前前端 `Cargo.lock` 仅随 `M2` 的 `mimalloc`/`libmimalloc-sys` `+19` 行，**不与 `4.15.0` 对齐**。
2. **`B2`（`HS-03` ② RSS 门）—— 已收口（`155964e1`，2026-12-02）**：按所有者裁定先插桩定因、再降真实峰值，红线 `128 MiB` 未动，整包同进程连跑 3 次 `120/120` 绿；「单进程隔离过关」与「放宽阈值」两项被明确否决且未采用。完整过程与残余风险见 §十.1，数据见 §二.3 ②-b。以下两选项为裁定前的备选记录，**已由 §十.1 取代**——
   - (a) 由所有者批准「测量口径修正」：把「进程级 `RssAnon+VmSwap` 净增值」改为「洪峰窗口内的峰值采样 − 稳定基线」，或把测试进程的分配器与生产对齐（解除遗留 #1 的 `cfg(test)` 例外），**红线 `128 MiB` 不动**；或
   - (b) 认定 143.0 MiB 是真实驻留，则须开一个后续切片降低 exec 洪峰管线的峰值占用（`Capture` / spill gate / 模型面水化三处），**不得靠调高阈值过关**。
   > 按宪法 #12/#13，本棒**不自行**选择 (a) 或 (b)：`flood.rs` 不在 `P9-3` 允许修改白名单内，改它属越界。
3. `B1`/`B2` 闭环后，Reviewer 需亲手复跑 **[P9-3 spec](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 全文**（并按 §二.3 抬头补齐 `flood`/`aging`/`batch` 三道过滤器），确认 §七 负载敏感项之外的失败门数为 0，方可签 `GO`。
4. 合入顺序建议：先 `git fetch` 核对 `main @ 5f001105` 之上的并发写入（本分支落后 1 笔），确认 `git merge-tree --write-tree main HEAD` 零冲突后，后端 `--no-ff` 合入 → 前端 `--no-ff` 合入 → 对 `../qaqh-gpui` 正式目录复跑 `scripts/hard-standard-gpui-bridge.sh` 闭环 → 清理两个临时 worktree。
5. 本报告 §五 ⑼（`qaqh-protocol` 2 行注释删除）与 §六 十条遗留，需在 `27.0.0-alpha.1` 开工前给出处置口径；§五 ⑺（`ExecOutputDelta.spilled` 恒 `false`）与 §六 #9（blob 淘汰开放口）属**产品待收口项**，建议列为 `27.0.0` 的 P0 候选。
---

## 十、所有者裁定与后续切片（2026-12-02 · 本棒交接时点）

> 本节记录所有者对本报告两项硬阻断的**当场裁定**，作为后续切片与 Reviewer 复核的权威口径（宪法 #10：被否决方案必须留痕，防止反复重提）。

### 十.1 `B2`（`HS-03` ② RSS 门）裁定：**本次不签 `GO`，开后端小切片先定因** → **已收口（`155964e1`）**

- **裁定原文口径**：先不签 `GO`；在前端 `M2`/`M3` 并行窗口内开后端小切片，**先做 `mallinfo` / `smaps` 插桩定因**，再据此「降低 exec 洪峰真实峰值」或「把 `cfg(test)` 分配器与生产 `mimalloc` 对齐」，二者择一落地。
- **明确否决（不得再提）**：⑴ 靠把该用例挪进单进程隔离上下文过关；⑵ 放宽 `128 MiB` 红线或改成「相对基线」判据。
- **本棒已掌握、待插桩证实的事实**：
  - 观测口径是 `proc_memory()`＝`/proc/self/status` 的 `RssAnon + VmSwap`（**进程级总量**，`concurrency.rs:175`），不是 exec 管线自身的驻留；
  - `drain_turn`（`mod.rs:510-528`）**保留全部帧**到 `Vec<SessionEventFrame>`，该例实测收 `8–11` 帧、水位 `end_offset = 33554432 B`，即**测试客户端自身常驻约 32 MiB 帧数据**，与 exec 管线无关；
  - 因此 `103.7–143.0 MiB` 的波动至少包含「测试侧帧保留 + 线缆编解码副本 + 分配器 arena 未归还」三部分，**单凭该断言无法判定 exec 管线真实峰值**。
- **待插桩回答的问题**：`mallinfo2().uordblks`（在用堆字节）与 `smaps_rollup` 的 `Anonymous`/`Rss` 在「供应商首轮 → exec 产出 → 模型面水化 → 回合收口」四个相位各自的增量，用以定量切分「真实驻留」与「分配器未归还」。
- **完成判据**：插桩数据落盘 + 依裁定择一修复后，该例在 **`qaqh-daemon` 整包同进程 `--test-threads=1`** 下连续 `>= 3` 次全绿（不是单进程隔离），且红线仍为 `128 MiB`。
- **收口记录（2026-12-02，提交 `155964e1`）**：判据全部满足——插桩落盘（§二.3 ②-b 三行表）、定因为测试装置自身 `32.0 MiB` 帧副本、gate 改为边收边弃 + 聚合计数、红线 `128 MiB` 一字未动、整包同进程**连跑 3 次 `120 passed / 0 failed`**（`67.74 s` / `68.01 s` / `67.55 s`）。附带发现：`mallinfo2` 因 workspace lint `undocumented_unsafe_blocks = "deny"`（要求 SAFETY 注释）与 `HS-01 gate-7`（禁 `crates/**/src/**` 任何注释）**互斥而不可用**，故插桩只走 `/proc`；该约束已登记，若后续需要分配器内视，须先裁决这两条规则的优先序。
- **残余风险（如实）**：并发前端编译负载下复跑出现 **1 次 2 例红**，其中一例确认是 `L-01` 的 health 探针实测 `37.98 ms > 20 ms` 红线；**另 1 例用例名未留存**（该次输出被过滤，仅知同处并发编译窗口内），故不臆测归类。结论：**`HS-03` ①/② 的延迟与内存红线都必须在空载窗口复跑**，Reviewer 复跑前请确认 `uptime` 负载 < 2.0 且无并发 `cargo`。

### 十.2 `B1`（前端线）裁定：**先把用户 6 个在途 WIP 提交到前端 `main`，再让 `M2`/`M3` 变基** → **已收口（`1f42e72`）**

- 已执行：`../qaqh-gpui` `main @ b63f6dc → b11c4d8`（`chore(gpui): 归档 v4.15 M2/M3 开工前的用户在途改动（6 文件 +910/-34）`），6 个文件**逐字节原样归档**，未做任何内容修改；该提交**未经编译/测试验证**（提交时同期有前端 `M2`/`M3` 在并发编译，按宪法 #14 不并发编译）。
- 前端 `M2`/`M3` 分支 `perf/v4.15-gpui-memory-and-render`（worktree `../qaqh-gpui-wt-v4.15`）须**变基到 `b11c4d8`** 后继续；`timeline.rs` / `store.rs` 的「净行数负增长」口径以变基后基线为准（用户 WIP 已给 `timeline.rs` +359 行、`store.rs` +105 行，不得计入 `M3` 成绩）。
- **收口记录（2026-12-02）**：前端子代理已完成变基（`b11c4d8` 为祖先、零冲突）并交付 `1f42e72`：`timeline.rs` **−84**、`store.rs` **−130**（均相对变基后基线负增长，尺子按要求执行），新增模块 `window_budget/{mod,tests}.rs`、`blob_cache.rs`、`nav_projection.rs`、`sealed_row.rs`、`timeline_overlay.rs`、`composer_dock.rs`、`handoff_facts.rs` 全部 `< 450` 行；`HS-05` 四道由本报告复跑 **4/4 全绿**（§二.5）。过程事故已如实登记：脚本化整文件重写曾把 5 个 **CRLF** 文件改成 LF（4111 行幽灵 diff），已按原 blob 逐字节恢复并压缩为单个提交。

### 十.3 下一棒接手顺序（1–2 已完成，剩 3–4 交 Reviewer）

1. ~~前端 `M2`/`M3` 跑完 → `HS-05` 四道全绿 → 回填 §二.5~~ **已完成（`1f42e72`，4/4 绿）**；
2. ~~后端 `B2` 插桩小切片 → 整包连跑 `>= 3` 次绿 → 回填 §二.3 ② 与 §五 ⑾~~ **已完成（`155964e1`，3×`120/120` 绿）**；
3. **Reviewer 亲手复跑** [P9-3 spec](specs/v4.15/P9-3-hs05-gpui-bridge-and-2700-signoff.spec.md) §2 全文：须**补齐 `hard_standard::{flood,aging,batch}::` 三道过滤器**（脚本第 4 步只写 `concurrency::`），且在**空载窗口**（`uptime` < 2.0、无并发 `cargo`）跑 `HS-03` ①②（§十.1 残余风险）；
4. 签 `GO` → 双仓 `--no-ff` 合入 `main` → 后端合入后重生成 `../qaqh-gpui/Cargo.lock` → 对正式 `../qaqh-gpui` 复跑 `HS-05` 闭环 → 清理两个临时 worktree。

---

## 十一、Reviewer 独立复验、前端 4 项阻断整改与终审 `GO` 签发（2026-12-02）

- **Reviewer**：Gemini Antigravity（按 [V4_12_TO_V4_15_REVIEWER_GUIDE.md](V4_12_TO_V4_15_REVIEWER_GUIDE.md) 零信任五条铁律独立复跑全套门禁并逐文件深审双仓 diff）。
- **初审复跑实测（后端 `104f530e`）**：
  - `HS-01` 10/10 门全绿 + **3 项负向“会咬人”抽检**（`turn_engine` 注入 `"handoff"`、`qaqh-protocol` 注释注入 `serde_json`、`qaqh-tools` 注入 `// narrative`）全部 `exit != 0` 咬住；
  - `RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` 零告警；`qaqh-llm` `413`（`>= 412`）、`qaqh-engine --lib` `183`（`>= 169`）；
  - `HS-02` `4/4`（`2.00 s`）、`HS-04` `5/5`（`3.17 s`）、`HS-06` `2/2`（`0.12 s`）、`shell_lock_tests` `1/1`、`cross_root_isolation` `1/1`、`mimalloc_reclaim` `1/1`；
  - `HS-03` 四模块全补跑：`concurrency`（`list <= 4.83 ms` / `health <= 2.86 ms` / `create` 增量 `+4.49 ms`）、`flood`（峰值 `75.6 MiB` / 收口 `63.4 MiB` / 净增 `57.9 MiB < 128 MiB` / 外置日志 `33,554,432 B` 逐字节相等）、`aging`（`round200=59.5 MiB` / `round1000=60.3 MiB` / 峰值 `60.3 MiB` / 斜率 `0.79 MiB` / `/dev/ptmx` 净增 `0`）、`batch`（双读并发 `755 ms < 1.5×781 ms` / 双写串行 `+264 ms` / 取消 `ptmx 0→0`）；
  - `qaqh-daemon` 整包同进程 `--test-threads=1`：**`120 passed / 0 failed`（`67.25 s`）**；后端 17-crate 回归矩阵：**`1777 passed / 0 failed / 4 ignored`**。
- **初审发现的前端 4 项硬阻断（`1f42e72`）与同窗整改（`c32c86c`）**：
  1. 三处新增 LRU 缓存（`blob_cache.rs` / `sealed_row.rs` / `highlight.rs`）命中热路径存在 `order: VecDeque` 无界增长泄漏 + 覆写同键未扣旧字节 → 增补 `order.len() > entries.len() * 4 + 64` 压实守卫、修正覆写字节计账，并新增 3 项 10,000 次热点命中反证单测；
  2. `store.rs` 滚动回调与 `timeline_overlay.rs` 渲染的 `away` 判据分裂（缓速上滚 `<24px` 提前锁死导致浮标永久不显示）→ 抽取唯一真源 `away_from_list(&ListState)` 供两侧共用，并新增缓速跨阈值翻转反证单测；
  3. `BridgeMsg::Snapshot` 与 `close_session` 未同步/归零 `DaemonStore.projection`、`store_focus_at` 永不清理已淘汰键、以及 `terminal_panel.rs` 空选与退场路径反向急切建网 → 全部收口修复（`compact_inactive` 同步清空 `timeline_items` 并调用 `trim_related()`）；
  4. `daemon.rs`（`+59`）与 `terminal_panel.rs`（`+40`）违反宪法 #8 与 `M2 §5.3` → 抽离 `store_cache.rs`（232 行）与 `terminal_panel_state.rs`（111 行），相对基线 `b11c4d8` 终值：`daemon.rs` **−134**、`store.rs` **−130**、`timeline.rs` **−84**、`terminal_panel.rs` **−64**、`sidebar.rs` **−3**，且 `highlight.rs` / `store.rs` 严格保持原 CRLF 行尾零污染。
- **复审终验（`c32c86c`）**：前端 `RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins` 零告警；`HS-05` 跨仓门禁 **4/4 全绿**（`render` 4 + `session` 36 + `wire` 3 = **43 passed / 0 failed**，跨进程握手 `running uptime_ms=96 peers=1` → 优雅停机零残留）。
- **终审裁决**：**`GO`** —— 准予双仓 `--no-ff` 合入 `main`，同步前端 `Cargo.lock` 对齐 `4.15.0`，对正式双仓目录复跑 `HS-05` 闭环，清理两个 `v4.15` 临时 worktree，并打标签 `v4.15.0`。未验范围维持 §八 如实登记（无图形会话真窗口目视/帧级计数、Windows 实机、真实 GitHub Actions 运行）。
