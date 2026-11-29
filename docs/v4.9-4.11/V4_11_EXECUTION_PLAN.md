# V4.11 执行计划：电脑端前后端真实桌面联调、OS 级 OOM 免疫护栏与 v4 桌面封板

> **状态**：`代码与机器验收已收官（真窗口 W-01..W-12 待实机联调）` · 2026-11-30 · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1–17 条）、[ADR-0042](../adr/0042-ringing-v3-rust-native-ipc-and-quic.md)、[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md)、[ADR-0050](../adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[V4_10_TO_V4_11_HANDOFF.md](V4_10_TO_V4_11_HANDOFF.md)
>
> **工程定位**：`v4.x` 线的最终桌面封板版本——不引入新大架构，集中完成 Linux / Windows 电脑端（`../qaqh-gpui` + 新内核 `qaqh-daemon`）全流程真窗口联调、`v4.10` 交接遗留收口，以及针对 8 GiB 宿主机实测暴露的 **Linux cgroup OOM 连坐灭门 GPUI 问题** 落地 OS 级进程树隔离与资源护栏；封板后按 [V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md) 进入 `v4.12`–`v4.15` 反腐清场与硬标准铁闸，随后按 [V27_0_ALPHA_1_PLAN.md](../v27.0/V27_0_ALPHA_1_PLAN.md) 正式进入 `27.0.0-alpha.1`（Agent Teammate 平等队友体系 → PTC → 远端 QUIC + Mobile）。

---

## 一、施工纪律（沿用 `v4.10` 单切片 `handoff` 协议）

- **双仓单活跃 worktree**：后端 `../qaqh-wt-v4.11`（分支 `test/v4.11-desktop-qa-and-oom-guard`），前端 `../qaqh-gpui-wt-v4.11`（分支 `feat/v4.11-v410-sync-and-desktop-seal`）；全仓禁用 `git checkout`；
- **宿主机资源守卫（7.7 GiB RAM / 8 核基线）**：后端统一携带 `CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target` 与 `-j2`；
- **零新增后台轮询线程**：本版本新增的资源遥测与 OOM 保护必须全部走 **OS 原生机制（cgroup v2 / Job Object / `oom_score_adj`）+ 按需采样**，严禁引入新的定时轮询线程或让 LLM 实时参与毫秒级 OOM 斩杀；
- **零 `sudo` 提权原则**：一切桌面壳、守护进程与沙箱/cgroup 隔离必须运行在普通用户态（`systemd --user`），严禁要求 `sudo` 提权运行 `qaqh-gpui` 或 `qaqh-daemon`。

---

## 二、切片拓扑（`D1-0` – `D1-3`）

```text
  [D1-0] 双仓基线对齐：流式真增量热修入库 + GPUI Cargo.lock/PROTOCOL_REV=2 同步 + 最小联通
     │
     ▼
  [D1-1] GPUI 消费 ToolArtifactView/ToolFailureView + Blob 预取 + v4.10 交接遗留收口
     │
     ▼
  [D1-2] OS 级 OOM 免疫与 exec 资源护栏（Daemon 脱离前端 cgroup + 硬内存护栏 + 按需遥测 + LLM 归因）
     │
     ▼
  [D1-3] Linux/Windows 真窗口全清单验收 + 8 GiB 压测 + 版本 4.11.0 桌面封板
```

### 切片设计规格（2026-11-29 定稿，实施以规格为准）

| 切片 | 设计规格 | 架构 ADR |
|---|---|---|
| `D1-0` | [specs/v4.11/D1-0-baseline-alignment-and-minimal-link.spec.md](specs/v4.11/D1-0-baseline-alignment-and-minimal-link.spec.md) | — |
| `D1-1` | [specs/v4.11/D1-1-tool-view-consumption-and-handoff-closeout.spec.md](specs/v4.11/D1-1-tool-view-consumption-and-handoff-closeout.spec.md) | [ADR-0050](../adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md) 附录 |
| `D1-2` | [specs/v4.11/D1-2-os-oom-immunity-and-exec-resource-guard.spec.md](specs/v4.11/D1-2-os-oom-immunity-and-exec-resource-guard.spec.md) | [ADR-0051](../adr/0051-exec-os-resource-guard-and-daemon-cgroup-escape.md) |
| `D1-3` | [specs/v4.11/D1-3-desktop-acceptance-and-v4110-seal.spec.md](specs/v4.11/D1-3-desktop-acceptance-and-v4110-seal.spec.md) | — |

---

## 三、分切片详细规格

### `D1-0`：双仓基线对齐与最小联通
- **目标**：让 `../qaqh-gpui` 在 `--locked` 下零摩擦接入 `v4.10`（含 2026-11-29 流式真增量修复）后端，确认两端 `PROTOCOL_REV = 2` 与新 `PROTOCOL_FINGERPRINT` 握手绿灯。
- **核心动作**：
  1. 后端确认 2026-11-29 流式增量切片修复（`provider_display.rs` 三路增量切片 + 红→绿反证）已合入并生效；
  2. `../qaqh-gpui` 刷新并提交 `Cargo.lock`（后端 path 依赖由 `4.8.0` 对齐至 `4.10.0`），确保 `cargo check --locked -j2` 与 `scripts/check-capabilities.py` 全绿；
  3. 补齐 `../qaqh-gpui/crates/qaqh-gpui-session/src/timeline.rs` 中 `v4.9` 新增静态 MCP 工具（`mcp_list` / `mcp_call`）的中文摘要、图标与分桶；
  4. 修正 `../qaqh-gpui/crates/qaqh-gpui-shell/src/settings_ui.rs:1279` 遗留标签 `"RingingV2 契约"` → `"RingingV3 契约"`（同步修正 `terminal.rs` / `terminal_panel.rs` 注释）；
  5. 确认旧 `qaqh.db`（`schema <= 13`）在桌面端启动时给出清晰重库提示（Fail-Closed）。

### `D1-1`：结构化工具卡直通与 `v4.10` 交接清单收口
- **目标**：兑现 RingingV3 初心（前端只做薄投影，彻底淘汰工具输出文本猜测解析），同时关清 [V4_10_TO_V4_11_HANDOFF.md](V4_10_TO_V4_11_HANDOFF.md) 登记的 4 项遗留。
- **核心动作**：
  1. **前端消费 `ToolCallView.view` 与 `ToolCallView.failure`**：
     - `../qaqh-gpui/crates/qaqh-gpui-session/src/timeline.rs` 优先渲染 `tool.view: Option<ToolArtifactView>`（17 变体结构化卡片）与 `tool.failure: Option<ToolFailureView>`（5 字段脱敏错误卡：显示 `stage` / `code` / `retryable` / `summary` / `recovery_hint`），删除无 `exec_session` 时的 `serde_json::from_str(&raw_output)` 猜测解析；
     - `../qaqh-gpui/crates/qaqh-gpui-session/src/store.rs::collect_blob_hashes` 补扫 `tool.view` 内嵌的 `ContentRef::Blob`（`FileRead.content` / `ImageArtifact.image` / `ExecOutput.output` / `WebDocument.content` / `External.payload`），防止大载荷/工具图不拉取；
  2. **收敛 `v4.10` 交接遗留 4 项**：
     - 接通 `EmitActivity` 事件与 `directory.activities()` 消费面；
     - 收敛 `TodoItemView` 双形状分歧（v3 直通版与宿主 `TodoListSnapshot` 版统一单形状）；
     - 核对并统一 `qaqh-core-vocab` 枚举在 JSON/TS 面的序列化命名（消除 `snake_case` vs `PascalCase` 隐性假设），同步重生成 TS 导出目录 `qaqh/`；
     - 复核并修复 `apply_patch` 存量 scenario 015 失败（或在 ADR-0050 明确归档原因）。
  3. **面向 `27.0.0-alpha.1`（[ADR-0053](../adr/0053-agent-teammate-peer-model.md)）的旧子代理最小安全止血与防新债纪律（不改 schema、不扩协议）**：
     - **严禁继续向旧 `parent-owned` 子代理树追加新特性或让 `../qaqh-gpui` 硬编码 `/root/...` `AgentPath` 解析**：前端 Team/子代理消费只认 `session_id` 与后端投影快照，避免 `27.0.0-alpha.1` 退役 `AgentPath` 时二次返工；
     - **两处高危生命周期止血（可选同窗随 `D1-1` 落地，≤ 40 行）**：
       1. 堵住子代理 `handoff` 沙箱逃逸与空正文假完成：`fork_handoff_successor` 对存在 `parent_session_id` 的封箱会话保持原 `parent_session_id`（防止子代理 handoff 后逃逸到 `SandboxMode::Main` 并污染顶层会话列表），且 `route_turn_terminal` 命中已封箱子会话时跳过早熟 `Completed` 推送；
       2. 堵住 `unload_idle_sessions` 连坐强杀仍在运行的子代理：父会话存在任一非 `Idle` 子代时跳过本轮空闲卸载。

### `D1-2`：OS 级 OOM 免疫与 `exec` 资源护栏（新增核心防线）
- **背景事故（2026-11-29 实机取证）**：
  - 在 8 GiB Linux（KDE Plasma + systemd）本机运行 `qaqh-gpui` 并经 `exec` 编译 `node` 时，内核 OOM killer 实际先击杀了 `node-MainThread`（PID `873990`，RSS `2.44 GiB`）；
  - 但由于 `qaqh-gpui` → `qaqh-daemon` → `node` 三代进程继承了同一个 `app-...qaqh-gpui@....service` cgroup（默认 `OOMPolicy=stop` + `KillMode=control-group`），触发 `systemd --user` 连坐灭门，把仅占 `15 MiB` 的 `qaqh-gpui` 与 `11 MiB` 的 `qaqh-daemon` 一并杀光。
- **设计原则（三层分治，零新二进制、零 `sudo`、零新增后台轮询线程）**：
  1. **层 1 — Linux `qaqh-daemon` 逃逸前端 cgroup（治连坐的根本）**：
     - 在 [crates/qaqh-client/src/discovery.rs](../../crates/qaqh-client/src/discovery.rs) 的 Linux 冷启动路径中，探测用户态 `systemd-run --user` 是否可用；
     - 可用时以独立瞬态 user service 启动 `qaqh-daemon`（非 `--scope`，启动后立即返回、生命周期与前端彻底解耦）：
       ```bash
       systemd-run --user \
         --unit="qaqh-daemon-<channel>-<nonce>" \
         --property=OOMPolicy=continue \
         --property=KillMode=process \
         <daemon_exe> ...
       ```
     - 无 systemd 环境（容器/非 systemd 发行版）平滑回退至原有直接 `spawn`；
     - 额外收获：关掉 `qaqh-gpui` 窗口时，KDE 停止 `app-*qaqh-gpui*.service` 不再连坐杀死后台运行中的 `qaqh-daemon` 及其在飞任务（兑现宪法 #5“断联不杀进程”）。
  2. **层 2 — `exec` 子进程树精准靶标与 OS 原生硬内存护栏（毫秒级保命，不找 LLM 商量）**：
     - **Linux**（`crates/qaqh-process-tools`）：
       - 所有 `exec` 子进程在 `pre_exec` 阶段将 `/proc/self/oom_score_adj` 单向调高至 `500`～`700`（非特权进程内核直接允许，无需 `sudo`），确保全局内存吃紧时内核永远优先精准点杀 `node`/`cargo`/`rustc`，绝不碰 `qaqh-daemon`（200）与 `qaqh-gpui`（200）；
       - 当 `systemd-run --user --scope` 可用且配置开启资源护栏时，为单次 `exec` 进程树挂 cgroup v2 上限：
         - `MemoryHigh`（软上限：例如 `max(512MiB, host_total - 1.5GiB)` 或可配值）：超限时内核自动限速回收该子进程树，不杀进程但防止桌面卡死；
         - `MemoryMax`（硬斩杀线：例如 `max(768MiB, host_total - 800MiB)` 或可配值）：触顶时毫秒级**只杀该 `exec` scope**，100% 免疫连坐；
         - `CPUQuota`（可选配置）：避免满核编译饿死桌面渲染线程。
     - **Windows**（`crates/qaqh-process-tools` / `crates/sbx-win`）：
       - 复用原生 **Job Object** 挂载 `JobMemoryLimit` 与 `CpuRateControl`（按配置生效，默认保守不误伤常规构建）。
  3. **层 3 — 事中按需 `[resource]` 遥测行 + 事后结构化 `resource_oom_killed` 失败卡（把“换招重跑”交给 LLM）**：
     - **按需遥测（零后台轮询线程）**：仅在 `exec_command` / `write_stdin` 本来就要返回给 LLM 的瞬间，按需读一次进程树 RSS（cgroup `memory.current` / `memory.peak` 或 `/proc` 树聚合）与宿主机 `MemAvailable`，当任务仍在运行或达到高水位时在模型面输出尾部附带一行 ~15 tokens 的客观事实：
       ```text
       [resource] tree_rss=1.84GiB (peak=1.92GiB, host_avail=620MiB) elapsed=28s
       ```
       供 LLM 识别慢速泄漏/高并发长跑，在下一轮自主决定终止或换低并发参数；
     - **斩杀后精准归因**：当进程树因 cgroup `memory.events` (`oom_kill > 0`) / Windows Job 内存超限 / `SIGKILL (137)` 退出时，构造强类型 `ToolFailure`（`ErrorStage::Resource`、`code: "resource_oom_killed"`、`retryable: true`），并在 `recovery_hint` 中给出明确降级建议（如 `NODE_OPTIONS=--max-old-space-size=1536` / `cargo -j1`），让 LLM 自动换低内存参数重试。
- **允许修改白名单**：
  - `crates/qaqh-client/src/discovery.rs`
  - `crates/qaqh-process-tools/src/exec/**`、`crates/qaqh-process-tools/src/exec_session/**`
  - `crates/qaqh-tool-core/src/v2/failure.rs`（如需补标准 `resource_oom_killed` 构造辅助）
  - `crates/qaqh-config/src/**`（可选资源护栏阈值配置项，带安全默认值）
- **红→绿反证测试契约**：
  1. `linux_daemon_launch_escapes_parent_cgroup_when_systemd_available`：验证 Linux 下拉起命令参数包含 `OOMPolicy=continue`、`KillMode=process` 且无 systemd 时平滑回退；
  2. `linux_exec_child_raises_oom_score_adj_without_root`：验证派生出的子进程 `/proc/<pid>/oom_score_adj >= 500`；
  3. `exec_memory_limit_kills_only_child_and_reports_oom_failure_card`：在受限子 scope/Job 下跑一个故意分配超限内存的小测试子进程，验证**只有子进程被杀**、测试宿主与 daemon 存活，且结果产出 `ToolFailure { stage: Resource, code: "resource_oom_killed", retryable: true, recovery_hint: Some(...) }`；
  4. `exec_poll_appends_on_demand_resource_telemetry_without_polling_thread`：验证长跑进程轮询返回包含 `[resource]` 遥测行，且不新增任何后台轮询线程。

### `D1-3`：Linux / Windows 真窗口全清单联调与 `4.11.0` 桌面封板
- **真窗口端到端验收清单（每项实测留痕，未验项须如实登记）**：
  - [ ] 多轮流式中文正文 / 思考 / 工具参数（确认无复读、无乱序、吞吐 `tok/s` 正常）
  - [ ] 长对话向上分页与 `timeline_epoch` 截断一致性
  - [ ] 并行只读工具波次卡、写工具串行互斥、失败脱敏卡（`ToolFailureView` 无内部栈泄漏）
  - [ ] 文件变更 diff 面板与代码行差统计
  - [ ] 权限审批弹窗、Ask 表单交互、Hook 阻断提示
  - [ ] 内置 PTY 终端流式输出与窗口 resize
  - [ ] 32 MiB `exec` 洪峰泄洪闸（8 GiB 宿主机无卡死、无 OOM）
  - [ ] 重型 `node` / `cargo` 内存压测（触发 `D1-2` 护栏时仅杀编译子进程，GPUI 窗体与 daemon 零连坐，LLM 收到 `resource_oom_killed` 与降级提示）
  - [ ] 图片 Blob 外置上传与工具产出图片渲染（含 `ToolArtifactView::ImageArtifact`）
  - [ ] Handoff 封箱、开箱自动续推与会话血缘跳转
  - [ ] `windows-latest` CI 矩阵与 Windows 桌面实机验收（含 Named Pipe + `sbx-win` preflight）
- **封板动作**：
  - 根 `Cargo.toml` 版本递增至 `4.11.0` + `Cargo.lock` 同步（同步 `../qaqh-gpui/Cargo.lock`）；
  - 补记本计划进度台账与 `ADR-0050` 未验项关闭说明；
  - 审核通过后 `--no-ff` 合入双仓 `main`，清理 worktree，正式开启 [V4_12_TO_V4_15_REFORM_PLAN.md](../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md)。

---

## 四、机器验收脚本（`D1-3` 封板前必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 后端全目标与核心套件（含 D1-2 进程护栏反证）
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-client --lib
cargo test --locked -j2 -p qaqh-process-tools --lib
cargo test --locked -j2 -p qaqh-agent-runtime --lib
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture

# 2. 姐妹仓 qaqh-gpui 契约与编译门禁
python3 ../qaqh-gpui/scripts/check-capabilities.py
cargo check --manifest-path ../qaqh-gpui/Cargo.toml --locked -j2 -p qaqh-gpui-wire
```

---

## 五、实施进度台账

| 切片 | 状态 | 后端提交 SHA | GPUI 提交 SHA | 备注 |
|---|---|---|---|---|
| `D1-0` 双仓基线对齐与最小联通 | 🟩 后端/GPUI 代码收官（真窗口冒烟留待联调） | `3a52e534` | `9748490` | 旧库 Fail-Closed 实测 exit 78 + 机器码 + 中文指引；daemon 握手证据归 D1-3 机器脚本；GPUI `--locked` 全仓 check + capabilities 绿 |
| `D1-1` `ToolArtifactView`/`ToolFailureView` 接入与遗留收口 | 🟩 双仓收官（EmitActivity / TodoItemView 四合一 / rename_all / 015 / 三处止血 / GPUI 直通消费） | `bf46a257` · `aef97d34` · `a35b90dd` | `112d141` | 验收日志 D1-1-1..6 全 PASS；TS 重生成未执行（ADR-0050 收口对照表如实登记，去向 v4.12） |
| `D1-2` OS 级 OOM 免疫与 `exec` 资源护栏 | 🟩 后端收官（三层全绿；Windows Job 交叉编译面绿，实机归 D1-3 W-12） | `e0f7ae73` | — | `systemd-run --user`（层 1 cgroup 逃逸 + 非零退出回退 + provider 凭据透传）+ `oom_score_adj`（层 2a）+ scope `MemoryHigh`/`MemoryMax`/`MemorySwapMax` + spawn 回退（层 2b）+ Job Limit + `[resource]` 按需遥测（层 3）+ `resource_oom_killed` 失败卡 + `[exec.resource_guard]` 持久化/启动初始化；实机校准登记于 ADR-0051 实施记录 |
| `D1-3` Linux/Windows 全清单真窗口验收与 `4.11.0` 封板 | 🟨 机器脚本全绿（M-01..M-12）+ `4.11.0` 递增；真窗口 W-01..W-12 实测项如实登记未验（需真窗口人工联调） | 合入 `e50f0984`（封板 `29466a09`）| 合入 `f9d0cf3`（封板 `398f0d0`） | 机器套件全绿 + 复审整改回归绿；封板指纹 `345f5823…128d` @ PROTOCOL_REV=2；ADR-0050 收口对照 + ADR-0051 → 已实施；真窗口待实机联调 |
