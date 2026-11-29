# ADR-0051: exec 子进程树 OS 级资源护栏与 daemon cgroup 逃逸（Linux systemd-run / oom_score_adj / Windows Job Object）

状态: `已采纳（已实施）` · 2026-11-29 采纳（同日按实机验证修订 D1-2 归因与 FFI 细节）· 2026-11-29 同日实施收官（后端 `e0f7ae73`，红→绿反证 4 条全绿，见实施记录） · 依据 [AGENTS.md](../../AGENTS.md)（《项目宪法 v2》第 1、2、3、5、13、14 条）、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（宪法 #5「断联不杀进程」）、[ADR-0050](0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md)、[V4_11_EXECUTION_PLAN.md](../v4.9-4.11/V4_11_EXECUTION_PLAN.md) §三 D1-2 · **决策人：仓库所有者**

> 一句话：针对 2026-11-29 实机取证确认的「Linux cgroup OOM 连坐灭门 GPUI」事故，在 `v4.11` 落地**三层分治**的 OS 原生防线——daemon 经 `systemd-run --user` 瞬态 service 逃逸前端 cgroup、exec 子进程树经 `oom_score_adj` 精准靶标 + per-exec cgroup scope `MemoryHigh`/`MemoryMax`/`MemorySwapMax`（Windows 对应 Job Object）硬护栏、模型面按需 `[resource]` 遥测行 + 纯净结构化 `resource_oom_killed` 失败卡——零新二进制、零 `sudo`、零新增后台轮询线程，把「换低内存参数重跑」的决策权交给 LLM 自主完成。

---

## 一、事故取证（2026-11-29 实机，8 GiB KDE Plasma + systemd）

1. `qaqh-gpui` 经 `exec` 编译 `node` 时，内核 OOM killer 实际先击杀 `node-MainThread`（PID `873990`，RSS `2.44 GiB`）——**击杀本身是内核的正确行为**；
2. 但 `qaqh-gpui` → `qaqh-daemon` → `node` 三代进程继承同一 `app-...qaqh-gpui@....service` cgroup（systemd 默认 `OOMPolicy=stop` + `KillMode=control-group`），触发 `systemd --user` **连坐灭门**：仅占 `15 MiB` 的 `qaqh-gpui` 与 `11 MiB` 的 `qaqh-daemon` 一并被杀，桌面会话在飞任务全灭。

因果链的关键环节不是「谁被内核杀」，而是「谁和肇事者住在同一个 cgroup」。

## 二、决策

### 2.1 三层分治（细节冻结见 [D1-2 spec](../v4.9-4.11/specs/v4.11/D1-2-os-oom-immunity-and-exec-resource-guard.spec.md)）

| 层 | 机制 | 消除的因果环节 |
|---|---|---|
| 层 1 | Linux 冷启动路径探测 `systemd --user` 可达后，以**瞬态 service**（非 `--scope`，启动即返回）拉起 daemon：`--quiet --property=OOMPolicy=continue --property=KillMode=process --collect`，并显式 `--setenv` 透传 `QAQH_*`/`PATH`/代理等调用方关键环境；不可用平滑回退直接 spawn | daemon 不再住前端 cgroup → 关窗停服务不连坐（兑现 ADR-0048/宪法 #5「断联不杀进程」）、OOM 连坐失去宿主 |
| 层 2a | 所有 exec 子进程 spawn 后 `/proc/<pid>/oom_score_adj` 单向调高至 500–700（默认 600，同 uid 无特权放行） | 全局内存吃紧时内核永远优先精准点杀 `node`/`cargo`/`rustc`，绝不碰 GPUI/daemon |
| 层 2b | per-exec `systemd-run --user --scope --quiet --unit=qaqh-exec-<id>.scope`（**禁 `--collect`**），挂 `MemoryHigh = max(512 MiB, min(60% * total, total − 2 GiB))`、`MemoryMax = max(768 MiB, min(75% * total, total − 1200 MiB))`、`MemorySwapMax`（默认 `512 MiB`，测试可设 `0`）与可选 `CPUQuota`；Windows 复用根 `Cargo.toml` 既有 `windows-sys` 以 Job Object 挂 `JobMemoryLimit` + `CpuRateControl` + `KILL_ON_JOB_CLOSE` | 失控 exec 树毫秒级只杀自身，100% 免疫连坐，且在 8 GiB 宿主机上不会因阈值过高或 swap 抖动拖死桌面渲染 |
| 层 3 | 存活/高水位仅在 exec 返回 LLM 的瞬间按需读一次进程树 RSS / `MemAvailable`，输出冻结格式 `[resource] tree_rss=…GiB (peak=…GiB, host_avail=…GiB) elapsed=…s`（三项内存统一 GiB 两位小数）；OOM 终态通过 `systemctl --user show <unit> -p Result -p MemoryPeak`（随后 `reset-failed` 清理）/ Windows Job 限流 / `SIGKILL 137` 归因，在 `qaqh-process-tools/src/v2.rs` 直接产出纯净 `ToolFailure { stage: Resource, code: "resource_oom_killed", retryable: true }` + 降级 hint（不拼接退出前输出或 `[resource]` 行） | LLM 下一轮自主换低内存参数重跑，**不找毫秒级斩杀商量** |

### 2.2 关键设计决断

1. **护栏收口点在 `qaqh-process-tools`，不触碰 `qaqh-pty` 与 `sbx-win`**：两后端句柄均公开 `pid`，post-spawn 处置即可满足全部需求（上帝文件 `qaqh-pty/src/lib.rs` 1,090 行零增长）；Windows Job Object 复用根 `Cargo.toml` 已冻结的 `windows-sys = "0.61"`（零新外部 crate），不侵入 `crates/sbx-win`。
2. **`ErrorStage` 闭集 10 → 11 变体**（`Resource`）：`ToolFailureView` 前端 5 字段形状不变（V3 指纹不受影响），仅 `stage_code` 映射补 `"resource"`；`v2.rs` 命中 `resource_oom` 直接返回纯净 `Err(ToolFailure::resource_oom(...))`（不拼接退出前输出或 `[resource]` 行）。
3. **exec scope 归因机制（2026-11-29 本机 systemd 262 实测校准）**：触发 `MemoryMax` OOM-kill 后 cgroup 目录会立即被移除（`ENOENT`），且带 `--collect` 会同时抹除 unit 属性；因此 exec scope 显式命名 `--unit=qaqh-exec-<id>.scope` 且**禁用 `--collect`**，终态经 `systemctl --user show <unit> -p Result -p MemoryPeak` 读取 `Result=oom-kill` 与峰值内存，再于 `release()` 执行 `reset-failed` 清理。
4. **`PROTOCOL_REV` 维持 2**：本防线不触碰 `ringing-v3` 类型；指纹兜底由 D1-1 的 wire 换型统一处理。
5. **回退不是防御性补丁**：无 systemd 环境（容器/非 systemd 发行版/Windows）回退直接 spawn、scope spawn 失败回退原 argv，均为宪法 #14 资源守卫的显式设计语义（warn 留痕，不静默）。
6. **`KILL_ON_JOB_CLOSE = true`**：daemon 自身死亡时内核回收构建子进程树；与「断联不杀进程」不冲突——该原则保护的是 GPUI↔daemon 断联，而非 daemon 进程本体死亡。
7. **护栏目标是"失控树不拖死桌面"，同时兼顾 8 GiB 宿主机实情**：双界公式保证 2.44 GiB 级常规构建不受误伤，而在 8 GiB 宿主机上失控泄漏（> 4.6–5.8 GiB）与 swap 抖动会被及时截断。

### 2.3 被否决方案（防反复重提）

| 被否决方案 | 否决理由 |
|---|---|
| 对 exec scope 使用 `--collect` 并依赖退出后读 cgroup `memory.events` | 2026-11-29 本机（systemd 262 / kernel 7.4）实测证实：OOM-kill 后 cgroup 目录立即 `ENOENT`，带 `--collect` 同时导致 `systemctl --user show` 退化为 `Result=success` / `MemoryPeak=[not set]`，归因完全失效 |
| LLM 实时参与毫秒级 OOM 斩杀（后台轮询 + LLM 决策线程） | 违反计划「零新增后台轮询线程」；LLM 延迟量级与 OOM 不在一个数量级；层 3 只承担事后归因与下一轮自主调整 |
| `sudo` + 系统级 cgroup / setuid 辅助 | 违反零 `sudo` 提权原则（宪法 #14）；`oom_score_adj` 非特权同 uid 写入已满足全部需求 |
| eBPF 监督进程 / 独立守护二进制 | 违反「零新二进制」；OS 原生机制（systemd / Job Object）已完备覆盖 |
| portable-pty 内嵌 `pre_exec` 写 `oom_score_adj` | portable-pty `CommandBuilder` 无钩子；且必然触碰 god 文件 `qaqh-pty`（白名单外）。post-spawn 写入在 process-tools 侧即可达成同等效果（毫秒级窗口风险由层 2b scope 硬护栏兜底） |
| V2 面补同类护栏 | 违反宪法 #7 双栈期 V2 绝对冰封 |
| `apply_patch` 情景 015 改采上游「部分成功残留」语义 | Fail-Closed 全量预检（0 副作用）严格更优；残留状态导致不可幂等重试。归档于 D1-1 spec §5 |
| 以 `--scope` 拉起 daemon（替代瞬态 service） | scope 生命周期跟随调用方进程，前端退出即殃及 daemon——正是要消除的耦合 |

## 三、后果与风险登记

1. PTY + scope 组合的信号/终端语义兼容性为实机验证项（D1-3 清单项 8）；两次修复未果则 scope 收窄为仅 pipe 会话（D1-2 spec §8 停机条件）；
2. `memory.peak` 依赖 kernel ≥ 5.19，旧内核回退会话内自跟踪 peak；
3. Windows OOM 归因为启发式（退出码 + Job 限流查询），实机验收登记于 D1-3 清单项 12；
4. `systemd-run` 瞬态 service 的 daemon 日志落 journal，GPUI 侧日志面板感知方式不变（`daemon.lock` / endpoint 发现路径零变化）；
5. `sbx-win` 沙箱会话不适用本护栏（沙箱自身隔离承载），登记为边界而非缺陷。

## 四、实施跟踪

- 设计规格：[D1-2 spec](../v4.9-4.11/specs/v4.11/D1-2-os-oom-immunity-and-exec-resource-guard.spec.md)（含 4 条红→绿反证契约与上帝文件 ≤ 10 行接线纪律）；
- 验收：[D1-3 spec](../v4.9-4.11/specs/v4.11/D1-3-desktop-acceptance-and-v4110-seal.spec.md) 清单项 8 / 11 / 12；
- 验收日志：`V4_11_ACCEPTANCE_LOG.md` D1-2-1..6 行（全部 PASS）。

### 实施记录（2026-11-29 D1-2 收官回填）

- **落地面**：`qaqh-client/src/discovery.rs`（层 1 瞬态 service + 能力探测 + 非零退出回退 + provider 凭据白名单透传）、`qaqh-process-tools/src/exec_session/resource_guard.rs`（层 2/3 主体，独立子模块）+ `resource_guard_windows.rs`（Job Object `JobMemoryLimit`/`ProcessMemoryLimit`/`CpuRateControl`/`GlobalMemoryStatusEx`，`cfg(windows)` 经 `x86_64-pc-windows-msvc` 交叉编译通过）、`qaqh-types/src/config.rs` + `qaqh-config/src/resource_guard.rs`（`[exec.resource_guard]` 持久化与装载 clamp）、`qaqh-tool-core/v2/failure.rs`（`ErrorStage::Resource` 第 11 变体 + `resource_oom_killed`）、`qaqh-runtime/src/service.rs`（启动初始化与热重载共用 `apply_exec_resource_guard`）；
- **红→绿证据**：D1-2-1..4 全绿（daemon 逃逸产物断言 / 非零退出回退 / `oom_score_adj` 实读 ≥500 / 分层 A+B：真实 scope `MemoryMax=64MiB + MemorySwapMax=0` 斩杀 192MiB 超限进程 → `Result=oom-kill` 归因 → v2 纯净失败卡 → 同 manager 幸存命令完好 → `reset-failed` 零残留；遥测冻结格式 + `/proc/self/task/*/comm` 线程守卫 + `MemoryHigh` 仅自动/显式下发 + `exit 0` 跳过 `systemctl` + 无 scope 不误读外层 cgroup）；
- **实机校准补强（spec 未预见，实施中实测发现）**：① 层 2b exec 子进程为剥离环境（无 PATH），`systemd-run` 必须按绝对路径解析启动；② 层 2b bus 连接面（`XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS`）必须随 scope 包装透传进子进程，缺一即 "Failed to connect to user scope bus"；③ `MemoryHigh` 节流对纯匿名页（无 swap 可回收）构成直接回收活锁——永达不了 `MemoryMax`，仅设 `MemoryMax` 时不得自动下发 `MemoryHigh`（`wrap_argv` 已修；生产态 `MemoryHigh≈4.6GiB + MemorySwapMax=512MiB` 对纯匿名页行为待实机压测验证）；
- **诚实偏离**：`manager.rs` 全文 2158 行（较 `54761896` 的 2148 行净增 10 行，含提取 `spawn_pty_or_pipe` 与 `finalize_session` 脱锁，仍 >1000 行管制线上方；压到 ≤1000 需拆 exec 生命周期本体——建议 v4.12+ 收口）；
- **未验项**（承接 D1-3）：PTY + scope 真窗口实测、Windows Job Object 实机运行与 `windows-latest` CI 矩阵、生产默认 `MemoryHigh + MemorySwapMax=512MiB` 真窗口重型压测（清单项 8）。
