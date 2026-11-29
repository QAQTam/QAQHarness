# SPEC: D1-2 — OS 级 OOM 免疫与 `exec` 资源护栏

> **所属阶段**：`v4.11` 第 3 棒 · **前置要求**：`D1-1` 收口 · **下游交付**：`D1-3` 压测验收
> **本切片职责**：针对 2026-11-29 实机 OOM 连坐事故，落地三层分治防线——daemon 逃逸前端 cgroup、exec 子进程树精准靶标与 OS 原生硬护栏、按需遥测 + 纯净结构化 OOM 失败卡。零新二进制、零 `sudo`、零新增后台轮询线程。
> **总计划**：[V4_11_EXECUTION_PLAN.md](../../V4_11_EXECUTION_PLAN.md) §三 `D1-2`；架构决断 ADR：[0051-exec-os-resource-guard-and-daemon-cgroup-escape.md](../../../adr/0051-exec-os-resource-guard-and-daemon-cgroup-escape.md)（状态：`已采纳（待实施）`）。

---

## 0. 事故因果链 → 三层防线映射（设计总纲）

```text
内核 OOM killer 击杀 node（RSS 2.44 GiB）──这是正常且期望的行为
  └→ 但 qaqh-gpui / qaqh-daemon / node 三代同住 app-*qaqh-gpui* cgroup
       └→ systemd --user: OOMPolicy=stop + KillMode=control-group → 连坐灭门
            （15 MiB 的 GPUI 与 11 MiB 的 daemon 一并被杀 ← 事故本体）
```

| 层 | 消除的因果环节 | 机制 |
|---|---|---|
| 层 1 | daemon 不再住在前端 cgroup → 连坐失去宿主 | `systemd-run --user` 瞬态 service（非 `--scope`，启动即返回，透传调用方关键 env） |
| 层 2a | 全局内存吃紧时内核永远优先点杀 exec 子进程树 | 子进程 `/proc/<pid>/oom_score_adj` 单向调高 500–700 |
| 层 2b | 失控 exec 树不能拖死桌面 | per-exec `systemd-run --user --scope --quiet --unit=qaqh-exec-<id>.scope`（**禁 `--collect`**）挂 `MemoryHigh`/`MemoryMax`/`MemorySwapMax`/`CPUQuota`（Windows: Job Object） |
| 层 3 | LLM 自主换低内存参数重跑 | 存活/高水位按需 `[resource]` 遥测行 + OOM 终态纯净 `resource_oom_killed` 失败卡 |

## 1. 冻结设计一（层 1）：Linux daemon 逃逸前端 cgroup

**锚点**：`crates/qaqh-client/src/discovery.rs:163 spawn_daemon_process`（签名 `pub(crate) fn spawn_daemon_process(executable: &Path, data_root: &Path) -> Result<(), String>` **保持不变**）。

```rust
// discovery.rs 新增（Linux cfg）：
/// 探测用户态 systemd --user 与 systemd-run 可用性（不能仅查 `--version`，
/// 容器/无 user D-Bus 环境也会返回 0；应校验 user manager 可达如
/// `systemctl --user is-system-running` 非连接报错，或以进程级缓存记录首次
/// 失败并熔断，避免重复无效 spawn）。
fn systemd_user_run_available() -> bool;

/// 收集需显式透传给瞬态 service 的调用方环境变量：
/// systemd --user 瞬态 service 继承的是 user manager 激活环境而非调用方
/// shell 环境；必须显式 `--setenv` 透传：
///   - `QAQH_DATA_DIR=<data_root>`（权威覆盖）
///   - 所有 `QAQH_*`（如 `QAQH_BACKEND_ROOT` / `QAQH_CHANNEL` / `QAQH_DAEMON_ALLOW_PATH`）
///   - `PATH`（含 fnm 等用户态工具链路径，防 mcp/node ENOENT）
///   - 代理与日志变量：`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`（含小写）、`RUST_LOG`
///   - 已设置的模型 provider 凭据 env（如有，按固定白名单透传，不扫无关变量）
fn collect_daemon_passthrough_env(data_root: &Path) -> Vec<(String, String)>;

/// 纯函数构造：unit 名 = `qaqh-daemon-<root8>-<nonce8>`
/// （root8 = data_root 规范化路径哈希前 8 hex；nonce8 = ulid 片段）。
/// 返回 None = 环境不可用（探测失败）。
fn build_daemon_systemd_run_command(
    executable: &Path,
    data_root: &Path,
    nonce: &str,
    passthrough_env: &[(String, String)],
) -> Option<Vec<String>>;

/// 挂钩：spawn_daemon_process 内，Linux 且探测可用时优先走 systemd-run：
///   systemd-run --user --quiet
///     --unit=qaqh-daemon-<root8>-<nonce8>
///     --property=OOMPolicy=continue
///     --property=KillMode=process
///     --collect
///     [--setenv=KEY=VAL ...]
///     -- <daemon_exe> run
/// systemd-run 启动失败（dbus 缺席/单元冲突等）→ 记 warn 后回退既有
/// configure_detached 直接 spawn（回退是计划明确设计，非防御性补丁）。
```

语义冻结：
- **非 `--scope`**：瞬态 service 启动即返回，生命周期与前端彻底解耦；关闭 GPUI 窗口（KDE 停 `app-*qaqh-gpui*.service`）不再连坐 daemon——兑现宪法 #5「断联不杀进程」；
- daemon unit 可保留 `--collect`（daemon 不依赖 scope OOM 归因）；stdout/stderr 落 journal，可观测性提升；
- 既有 reaper 线程保留（等待的对象变为 `systemd-run` 短命进程）；daemon 存活判定仍由 `daemon_lock_held` 权威承担，本层零逻辑侵入；
- 无 systemd（容器/非 systemd 发行版/Windows）→ 原路径不变。

## 2. 冻结设计二（层 2）：exec 子进程树精准靶标与硬护栏

**收口点论证**：exec 两后端的子进程句柄均带 `pub pid`（`qaqh-pty/src/lib.rs:105 SpawnedSession` / `:432 SpawnedPipeSession`）→ **post-spawn 由 `qaqh-process-tools` 统一处置即可，全程无需触碰 `qaqh-pty`**（白名单纪律不破）。`Sbx`（Windows `sbx-win` 沙箱）会话由沙箱自身隔离承载，本护栏不适用（登记为边界）。

### 2.1 新模块：`crates/qaqh-process-tools/src/exec_session/resource_guard.rs`

```rust
// ── 配置（qaqh-config/src/resource_guard.rs 定义，此处持有快照）──
pub struct ResourceGuardConfig {
    pub enabled: bool,                     // 默认 true（Linux systemd 可用时生效 scope；Windows 恒可用 Job）
    pub memory_high_bytes: Option<u64>,    // None = 自动公式
    pub memory_max_bytes: Option<u64>,     // None = 自动公式
    pub memory_swap_max_bytes: Option<u64>,// None = 默认 512 MiB（防大 swap 掩盖硬斩杀/抖动桌面；测试可显式设 Some(0)）
    pub cpu_quota_percent: Option<u8>,     // None = 不设 CPUQuota
    pub oom_score_adj: i32,                // 默认 600，装载期 clamp 500..=700
}
// 自动公式（兼顾 8 GiB 桌面机与大内存机，取 min 防 8 GiB 机永不触顶，取 max 防小容器误伤）：
//   MemoryHigh = max(512 MiB, min(host_total * 60 / 100, host_total.saturating_sub(2 GiB)))
//   MemoryMax  = max(768 MiB, min(host_total * 75 / 100, host_total.saturating_sub(1200 MiB)))
//   （实机对照：7.7 GiB 宿主机 → MemoryHigh ≈ 4.6 GiB / MemoryMax ≈ 5.8 GiB；
//     32 GiB 宿主机 → MemoryHigh ≈ 19.2 GiB / MemoryMax ≈ 24.0 GiB。）
// host_total：Linux 读 /proc/meminfo MemTotal；Windows GlobalMemoryStatusEx。
// 公式语义：护栏目标是"失控树不拖死桌面"，不误伤 2.44 GiB 级常规构建——
// 2026-11-29 事故本体由层 1 + 2a 消除；2b 截断数 GiB 级泄漏与 swap 抖动。

// ── 运行时 ──
pub struct ExecResourceGuard { /* 持有原子/RwLock<ResourceGuardConfig> 快照 + 平台能力探测结果 */ }
impl ExecResourceGuard {
    /// argv 包装（Linux 且 enabled 且 systemd 可用）：
    ///   systemd-run --user --scope --quiet
    ///     --unit=qaqh-exec-<exec_session_id>.scope
    ///     -p MemoryHigh=<bytes>
    ///     -p MemoryMax=<bytes>
    ///     -p MemorySwapMax=<bytes>
    ///     [-p CPUQuota=<n>%]
    ///     -- <argv>
    ///
    /// 关键纪律（2026-11-29 本机 systemd 262 实测验证）：
    /// 1. 必带 `--quiet`：抑制 stderr 的 `Running as unit: ...scope` 噪音；
    /// 2. 必带显式 `--unit=qaqh-exec-<exec_session_id>.scope`：确定性命名，
    ///    零 `/proc/<pid>/cgroup` 迁移竞态；
    /// 3. **严禁使用 `--collect`**：OOM-kill 后 cgroup 目录会立即 ENOENT，
    ///    且 `--collect` 会同步把 unit 属性 GC 成 `Result=success` / `MemoryPeak=[not set]`；
    ///    不带 `--collect` 时，正常退出的 scope 仍由 systemd 自动卸除，而 OOM 态会保留
    ///    `Result=oom-kill` 与 `MemoryPeak` 供终态归因，并在 `release()` 中
    ///    `systemctl --user reset-failed <unit>` 清理。
    /// 4. 探测不可用或未启用 → 原样返回；PTY + scope 兼容性为实机验证项（D1-3），
    ///    spawn 失败回退原 argv（warn 留痕）。
    pub fn wrap_argv(&self, exec_session_id: &str, argv: &[String]) -> (Vec<String>, Option<String /*unit_name*/>);

    /// spawn 后挂载子进程靶标（同时登记 unit_name / pid 进 ResourceGuardRegistry）：
    ///   Linux: 写 `/proc/<pid>/oom_score_adj = config.oom_score_adj`（同 uid 无特权放行）；
    ///   Windows: 复用根 Cargo.toml 已冻结的 `windows-sys = "0.61"`（零新外部 crate，
    ///     不触碰 `crates/sbx-win`）——OpenProcess(PROCESS_SET_QUOTA|PROCESS_TERMINATE) →
    ///     Job Object 挂 JobMemoryLimit(=MemoryMax 公式值) + CpuRateControl(可选)
    ///     + JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE（daemon 死亡不残留构建进程）。
    /// 失败仅记 warn：本层为加固层，正确性责任在层 1 / 层 3 归因。
    pub fn attach_child(&self, exec_session_id: &str, pid: u32, unit_name: Option<String>);
}

pub struct ResourceGuardRegistry(/* HashMap<String, GuardHandle> 侧表，镜像 process_registry 模式 */);
impl ResourceGuardRegistry {
    /// 终态归因（在 finalize / result_from_core 阶段、release 之前调用）：
    /// - Linux（有 scope unit 且 exit_code 为 137 或非零）：优先查询
    ///   `systemctl --user show <unit> -p Result -p MemoryPeak --value`
    ///   （`Result == "oom-kill"` → `OomKillSource::SystemdScopeOom` + `peak_rss_bytes = MemoryPeak`）；
    ///   若无 systemd scope（回退模式）则仅由 `classify_oom` 按 `exit_code == Some(137)` 等归因。
    /// - Windows：查 Job Object 内存限流命中标志 / 峰值内存。
    pub fn oom_fact(&self, exec_session_id: &str, exit_code: Option<i32>, command: &str) -> Option<OomKillFact>;
    /// finalize 尾调用：释放句柄；Linux 若曾登记 scope unit 且处于 failed/oom 状态，
    /// 执行 `systemctl --user reset-failed <unit>`（静默忽略已自动卸载的正常 unit）。
    pub fn release(&self, exec_session_id: &str);
}

pub struct OomKillFact {
    pub source: OomKillSource, // SystemdScopeOom | Signal137 | JobMemoryLimit
    pub scope: String,         // unit 名 / job 标识 / "process"
    pub peak_rss_bytes: Option<u64>,
    pub recovery_hint: String, // 由 §2.4 纯函数生成
}
// 分类纯函数（红测核心，不依赖真 systemd/cgroup）：
fn classify_oom(exit_code: Option<i32>, systemd_result: Option<&str>, job_limit_hit: bool) -> Option<OomKillSource>;
```

### 2.2 `manager.rs` 接线（上帝文件 1,778 行纪律：净增 ≤ 10 行）

| 钩子 | 位置 | 行数 |
|---|---|---|
| `guard: Arc<ExecResourceGuard>` 字段 + 构造 | `ManagerInner` / `ExecSessionManager::new` | +2 |
| `wrap_argv`（接收 `id` 与 `argv`，返回 `(argv, unit_name)`） | `start_platform` spawn 前 | +1 |
| `attach_child` | spawn 成功、`session` 入表后 | +1 |
| `oom_fact` 采集与终态覆盖（**必须覆盖 `!starting_call` 的 `write_stdin` 轮询路径**） | `result_from_core` 内（优先于第 817 行 `!starting_call` 分支） | +2 |
| `release`（含 `reset-failed`） | `finalize_session` 尾（晚于 `oom_fact` 采集，可将已采集 `OomKillFact` 缓存在 `SessionCore`） | +1 |
| 按需遥测行拼接（§3，仅非 OOM 返回附行） | `result_from_core` 出口 | +2 |
| **合计** | | **≤ +9，完工报告附 `wc -l` 前后对照** |

> 注意执行时序：`finalize_session` 可能在 watcher 线程先于 `poll()`/`result_from_core` 运行，因此应在 `finalize_session` 调 `oom_fact(...)` 并将结果缓存在 `SessionCore` 字段中，再调 `release(...)`；`result_from_core` 直接读 `SessionCore` 缓存的 `Option<OomKillFact>`，彻底消除竞态。

### 2.3 失败卡契约扩展与全链路打通（`v2.rs` 端到端闭环）

1. **`crates/qaqh-tool-core/src/v2/failure.rs`**：
   ```rust
   // ErrorStage 追加第 11 变体（闭集扩展，10 → 11）：
   pub enum ErrorStage { /* ...既有 10 变体... */
       /// 资源护栏击杀（systemd scope MemoryMax / Job Object / oom_score_adj 靶标）。
       Resource,
   }
   // ToolErrorCode 内置码 + ErrorDetail 新变体 + stage_code 映射 "resource"：
   ToolErrorCode::resource_oom_killed()  // "resource_oom_killed"
   ErrorDetail::ResourceOom { scope: String, peak_rss_bytes: Option<u64> }
   //   detail_summary → "process tree exceeded memory limit (scope=<unit/job>)"
   // 构造辅助：
   ToolFailure::resource_oom(scope: &str, peak: Option<u64>, hint: &str) -> Self
   //   恒 .as_retryable()，recovery_hint 给降级建议（见 §2.4）。
   ```
2. **全链路透传（补齐原版 §5 断链）**：
   - `crates/qaqh-tool-core/src/tool_api/context.rs`：定义纯值结构 `pub struct ResourceOomFact { pub scope: String, pub peak_rss_bytes: Option<u64>, pub recovery_hint: String }`，`ExecCommandResult` 新增 `pub resource_oom: Option<ResourceOomFact>`；
   - `crates/qaqh-process-tools/src/exec_session/types.rs`：`ExecSessionResult` 新增 `pub resource_oom: Option<ResourceOomFact>`；
   - `crates/qaqh-agent-runtime/src/tool_exec_host.rs`：`exec_result_to_tool_core` 透传 `resource_oom`；
   - `crates/qaqh-process-tools/src/exec_session/tool.rs`：`ExecSessionToolOutput` 透传 `resource_oom: Option<ResourceOomFact>`（`#[serde(skip_serializing_if = "Option::is_none")]`）；
   - **`crates/qaqh-process-tools/src/v2.rs`**：`ExecCommandTool::run` 与 `WriteStdinTool::run` 在 `output.resource_oom` 为 `Some(fact)` 时，**直接返回 `Err(ToolFailure::resource_oom(&fact.scope, fact.peak_rss_bytes, &fact.recovery_hint))`**；未命中时保持 `Ok(exec_session_artifact(&output))`。
   - **产品取舍冻结（2026-11-29 确认）**：命中 OOM 时直接返回纯净结构化 `ToolFailure`（5 字段 `ToolFailureView` 自动经 `project_v3_failure` 抵达前端与模型面），**不需要**把退出前捕获的输出文本或 `[resource]` 遥测行拼入失败摘要/模型正文。

### 2.4 `recovery_hint` 降级建议表（冻结）

| 信号 / 命令行特征 | hint |
|---|---|
| 命令行含 `node` / `npm` / `pnpm` / `yarn` / `vite` / `tsc` | `process tree was OOM-killed; retry with lower memory footprint, e.g. NODE_OPTIONS=--max-old-space-size=1536` |
| 命令行含 `cargo` / `rustc` | `process tree was OOM-killed; retry with cargo -j1 (or reduced -j)` |
| 其它 | `process tree was OOM-killed; retry with lower parallelism or smaller inputs` |

## 3. 冻结设计三（层 3）：按需遥测行（零轮询线程）

**格式（冻结，机器可解析，三项内存统一 GiB 两位小数）**：
```text
[resource] tree_rss=1.84GiB (peak=1.92GiB, host_avail=0.61GiB) elapsed=28s
```
- 单行追加在模型面输出尾部；`tree_rss`/`peak`/`host_avail` **恒为 GiB 两位小数**，`elapsed` 恒秒整数；
- **触发条件**（零轮询铁律）：仅在 `exec_command` 首窗返回 / `write_stdin` 轮询返回的瞬间（`result_from_core` 出口，且**未命中 OOM 失败**）读一次，并满足任一：① outcome `Yielded`（长跑仍在运行）；② `tree_rss ≥ 高水位`（默认 1.00 GiB）；③ `host_avail ≤ 地板`（默认 1.00 GiB）。终态正常退出且未越水位 → 不附行；终态 OOM → 走 §2.3 纯净 `ToolFailure`，不附行；
- 数据源优先级：Linux scope 存活期间直读确定性路径 `/sys/fs/cgroup/user.slice/user-<uid>.slice/user@<uid>.service/app.slice/<unit>/memory.current` 与 `memory.peak`（kernel ≥ 5.19；无 `memory.peak` 回退会话内自跟踪 max）；无 scope → `/proc` 树聚合（自 `<pid>` 沿 ppid 收集，读 `statm` RSS）+ `/proc/meminfo MemAvailable`；Windows → Job `CurrentMemory` / `PeakJobMemoryUsed`，`host_avail` 用 `GlobalMemoryStatusEx`；
- peak 自跟踪存于 `ResourceGuardRegistry` 会话槽位（读与写均只发生在返回时刻，无后台线程）。

## 4. 配置面与热重载：`crates/qaqh-config/src/resource_guard.rs`（新模块）

```toml
[exec.resource_guard]
enabled = true                 # 缺省 true
# memory_high_bytes = ...      # 可选覆盖自动公式
# memory_max_bytes = ...       # 可选覆盖自动公式
# memory_swap_max_bytes = ...  # 可选覆盖默认 512 MiB（0 = 禁用 swap）
# cpu_quota_percent = ...      # 可选
# oom_score_adj = 600          # 装载期 clamp 500..=700
```
- `crates/qaqh-config/src/config.rs`（1,054 行上帝文件）：仅允许 ≤ 10 行薄接线（`ExecConfig` 增字段 + load 默认 + persisted 装配/落盘），解析与校验全部在 `resource_guard.rs`；
- **热重载接线**：沿用 `crates/qaqh-runtime/src/service.rs`（1,429 行上帝文件，严守 ≤ 10 行薄接线）既有 `apply_exec_env_overlay` / `spawn_exec_env_reloader` 通道，同步将 `config.exec.resource_guard` 刷入 `ExecSessionManager` / `process-tools` 配置快照（在飞会话不中断、新会话生效）。

## 5. 数据流矩阵

| 事实 | 权威来源 | 禁止占位值 | 消费方 |
|---|---|---|---|
| daemon 是否经 systemd-run 拉起 | user manager 探测 + spawn 实际返回 | 禁止静默吞失败（回退必须 warn 留痕） | 层 1 语义 |
| 子进程 `oom_score_adj` | `/proc/<pid>/oom_score_adj` 实读 | 禁止假设计算值 | 反证测试 2 |
| OOM 归因 | `systemctl --user show <unit> -p Result -p MemoryPeak` / Job 限流 / `classify_oom` 纯函数 | 禁止以"退出非零"一律归因 OOM；禁止带 `--collect` 导致归因丢失 | `v2.rs` → `ToolFailure(Resource)` |
| `tree_rss` / `peak` | scope cgroup 文件 / `/proc` 树 / Job 查询 | 禁止估算或后台轮询 | `[resource]` 行 |
| 护栏阈值 | `ResourceGuardConfig`（显式或自动公式） | 禁止内联魔法数 | `wrap_argv` / `attach_child` |

## 6. 允许修改白名单

- `crates/qaqh-client/src/discovery.rs`（+测试）；
- `crates/qaqh-process-tools/Cargo.toml`（仅 Windows target 追加 workspace 既有 `windows-sys = { workspace = true, features = [...] }`）与根 `Cargo.lock`；
- `crates/qaqh-process-tools/src/exec_session/{resource_guard.rs(新), manager.rs(≤10行), types.rs, tool.rs}`、`crates/qaqh-process-tools/src/v2.rs`、`crates/qaqh-process-tools/src/exec/**`（如遥测辅助复用）；
- `crates/qaqh-tool-core/src/v2/failure.rs`、`crates/qaqh-tool-core/src/tool_api/context.rs`；
- `crates/qaqh-agent-runtime/src/tool_exec_host.rs`；
- `crates/qaqh-config/src/{resource_guard.rs(新), config.rs(≤10行), dto.rs, lib.rs}`；
- `crates/qaqh-runtime/src/service.rs`（上帝文件 1,429 行：≤ 10 行薄接线用于 `[exec.resource_guard]` 热重载）；
- **禁止触碰**：`crates/qaqh-pty/**`（pid 公开字段已足够）、`crates/qaqh-ringing-v3/**`（`ToolFailureView` 形状 5 字段不变，指纹不受影响）、`crates/sbx-win/**`。

## 7. 红→绿反证契约（不可弱化）

1. `linux_daemon_launch_escapes_parent_cgroup_when_systemd_available`：
   - 断言 `build_daemon_systemd_run_command` 产物含 `--user`、`--quiet`、`--unit=qaqh-daemon-*`、`OOMPolicy=continue`、`KillMode=process`、`--setenv=QAQH_DATA_DIR=*`、`--setenv=PATH=*` 且**不含** `--scope`；
   - 探测不可用 → 返回 `None` → 调用方走直接 spawn（回退）；
   - 红证明：拆掉 `systemd-run` 分支 → 退化为直 spawn（连坐宿主回归）。
2. `linux_exec_child_raises_oom_score_adj_without_root`：
   - 真实派生 `sleep` 子进程 + `attach_child` → 实读 `/proc/<pid>/oom_score_adj ≥ 500`；
   - 红证明：拆掉 `attach_child` → 值为继承值（通常 0）。
3. `exec_memory_limit_kills_only_child_and_reports_oom_failure_card`：
   - 分层 A（所有环境必跑）：`classify_oom` 纯函数表驱动红→绿（`Result="oom-kill"` / `exit_code=137` / `job_limit_hit`）+ `v2::ExecCommandTool` / `WriteStdinTool` 命中 `resource_oom` 返回纯净 `Err(ToolFailure { stage: Resource, code: "resource_oom_killed", retryable: true, recovery_hint: Some(...) })`；
   - 分层 B（`systemd --user` 可用的实机必跑）：`MemoryMax=64 MiB` + **`MemorySwapMax=0`** + 无 `--collect` 的显式 scope 跑故意超限分配子进程 → 断言**仅子进程被杀**、测试宿主与 daemon 存活、`systemctl --user show` 归因命中 `Result=oom-kill`、`v2` 出口产出 `ToolFailure(Resource / resource_oom_killed)`，且 `release()` 后 `reset-failed` 无残留失败 unit；不可用环境该层 gate 跳过并如实登记；
   - 红证明：拆掉 `v2.rs` 的 `resource_oom` 分支或给 scope 误加 `--collect` → 测试必红。
4. `exec_poll_appends_on_demand_resource_telemetry_without_polling_thread`：
   - 长跑 `sleep` 轮询返回含 `[resource] tree_rss=` 且单位符合 GiB 两位小数格式；
   - 线程守卫：`/proc/self/task/*/comm` 集合在 start/poll 前后**零新增**除既有 `exec-watch-*`/`exec-read-*` 之外的线程名；
   - 红证明：改成后台轮询线程实现 → 线程守卫红。

## 8. 越界停机条件

1. 某层实现被证明必须改 `qaqh-pty` 或 `sbx-win` → 停工上报（白名单纪律优先于实现便利）；
2. 出现需要 `sudo` 的写法 → 停工（零提权铁律）；
3. `systemd-run --user --scope` 与 PTY 组合出现信号/终端语义破坏且两次修复未果 → 停工上报，scope 仅保留给 pipe 会话。

## 9. Machine Verification（对齐计划 §四）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target
cargo test --locked -j2 -p qaqh-client --lib
cargo test --locked -j2 -p qaqh-process-tools --lib
cargo test --locked -j2 -p qaqh-config
cargo test --locked -j2 -p qaqh-tool-core
cargo test --locked -j2 -p qaqh-agent-runtime --lib
```

## 10. 诚实登记项（D1-3 承接）

- PTY + scope 实机兼容性；`memory.peak` 依赖 kernel ≥ 5.19 的降级路径实测；
- Windows Job Object 全链路（`windows-latest` CI 矩阵 + 实机）；
- `sbx-win` 沙箱会话护栏不适用边界。
