# V4.11 验收日志（`D1-3` 诚实交付载体）

> 依据 [V4_11_EXECUTION_PLAN.md](V4_11_EXECUTION_PLAN.md) §三 `D1-3` 与 [D1-3 spec](specs/v4.11/D1-3-desktop-acceptance-and-v4110-seal.spec.md) §1 建立逐项登记制度：未验项必须如实登记并写明原因（宪法 #13）；FAIL 项回溯对应切片修复后复测。

登记模板：`| # | 清单项 | 日期 | 环境 | 证据（测试名 / 日志摘录 / 截图路径） | 结论（PASS / FAIL / 未验） |`

---

## 一、机器验收脚本（D1-3 spec §3，封板前必全绿）

| # | 脚本 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| M-01 | `cargo check --locked -j2 --workspace --all-targets` + Windows 交叉检查 | 2026-11-30 | main @ 4.11.0 复审整改（shared target，8 GiB） | Linux `--workspace --all-targets` EXIT=0；Windows `cargo check --target x86_64-pc-windows-msvc -p qaqh-process-tools --tests --locked -j2` EXIT=0（`resource_guard_windows.rs` 0 警告；全仓 Windows 编译与 Windows 实机运行仍未验） | PASS（Linux + process-tools Win 编译面） |
| M-02 | `cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-config` | 2026-11-30 | 同上 | 全部 `test result: ok`（core-vocab 25 + ringing-v3 19 + tool-core 62 [含迁入的 vocab snake_case golden 测试] + config 22 unit / 47 集成 [含 `[exec.resource_guard]` load/save 往返]） | PASS |
| M-03 | `cargo test --locked -j2 -p qaqh-session --test schema_v11_to_v12` | 2026-11-29 | worktree @ 4.11.0 封板态 | ok（D1-0 旧库门禁文案断言回归绿） | PASS |
| M-04 | `cargo test --locked -j2 -p qaqh-workspace --test apply_patch_engine_scenarios` | 2026-11-29 | worktree @ 4.11.0 封板态 | ok（015 归档态回归绿） | PASS |
| M-05 | `cargo test --locked -j2 -p qaqh-client --lib` | 2026-11-30 | main @ 4.11.0 复审整改 | 29 绿（含 D1-2-1 cgroup 逃逸 + `systemd-run` 非零退出回退 + provider 凭据白名单透传） | PASS |
| M-06 | `cargo test --locked -j2 -p qaqh-process-tools --lib` | 2026-11-30 | main @ 4.11.0 复审整改 | 98 绿（含 D1-2-2/3/4 全部反证 + 层 B 实机斩杀 + `MemoryHigh`/exit 0 跳过/`rsplit_once` 全子树遥测） | PASS |
| M-07 | `cargo test --locked -j2 -p qaqh-agent-runtime --lib` | 2026-11-29 | 同上 | 103 绿（含 D1-1-1 活动快照与 D1-1-5 三处止血回归） | PASS |
| M-08 | `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1` | 2026-11-29 | 同上 | 69 绿。**时序敏感留痕**：`guard_02…_iroh`（PTY 回显 P99 红线 16.6ms）在套件重载下两轮实测 20.97ms/超线红，空载复跑 13.01ms 绿、封板态全量复跑绿（19.9s）；guard_02 量化守卫的余量在本机（8 GiB/debug profile）对环境负载敏感，代码路径核查确认 D1-2 护栏不触 daemon 交互 PTY（`shell/mod.rs:195` 直连 `qaqh_pty::spawn_pty`，不经 ExecSessionManager）。判定：环境抖动非回归；余量紧项建议 v4.12 评估放宽或降噪 | PASS（含抖动留痕） |
| M-09 | `cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture` | 2026-11-29 | 同上 | ok（交接文档 §6 时序敏感项一次过） | PASS |
| M-10 | `python3 ../qaqh-gpui/scripts/check-capabilities.py` | 2026-11-29 | GPUI worktree @ `112d141` | `V3 capability gate passed: protocol_rev=2, domains=12` | PASS |
| M-11 | `cargo check --manifest-path ../qaqh-gpui/Cargo.toml --locked -j2 -p qaqh-gpui-wire` | 2026-11-29 | 同上 | EXIT=0；gpui-wire 与后端共享同一 `qaqh-ringing-v3` 源（path 依赖单源） | PASS |
| M-12 | 握手终验（D1-3 spec §4.2）：`PROTOCOL_REV=2` + 封板指纹运行值 | 2026-11-30 | build.rs 生成物（后端与 GPUI 共享 target 全部构建产物） | `PROTOCOL_REV: u32 = 2`；封板指纹 `PROTOCOL_FINGERPRINT = 345f5823e3e63ab1a5180ff89b44839247845c4e271e0da337e39a489b59128d`（sha256 of core-vocab+ringing-v3 契约源，移除 `core-vocab/src/tests.rs` 后双仓编译期单源重算）。真窗口握手运行比对归 W-01/D0-7 未验项 | PASS（机器面） |

## 二、D1-0 双仓基线对齐

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D0-1 | 流式真增量热修已合入（`main @ 677ca1cf`，spec §1 勘察） | 2026-11-29 | 后端 main | spec §1 基线表留痕 | PASS |
| D0-2 | 旧库（`schema < 20`）daemon Fail-Closed 拒绝：非零退出 + `QAQH_DB_UNSUPPORTED_SCHEMA` + 中文重建指引 + 旧库不篡改 | 2026-11-29 | Linux 本机，`qaqh-daemon run` @ `3a52e534` 构建 | 实测：fixture `schema_version=13` → stderr 原文 `[QAQH_DB_UNSUPPORTED_SCHEMA] schema version 13 is not supported (expected 20); 旧版本数据库不兼容，请删除该数据库文件后重新初始化（Fail-Closed，拒绝自动迁移）: delete the database file to recreate it`，退出码 `78`；旧库行级完好（`SELECT MAX(version)` 仍 `13`，sqlite_master 零 DDL）。**诚实附注**：文件字节级有 WAL 头部翻转（被拒打开的 `PRAGMA journal_mode=WAL` 副作用，无任何行/DDL 变更）；字节级不可变需只读预检，超出 D1-0 白名单（`db/mod.rs` 仅文案），登记为观察项。红→绿：`qaqh-session --test schema_v11_to_v12` 文案断言（旧英文短句必红） | PASS |
| D0-3 | GPUI `check-capabilities.py`（PROTOCOL_REV=2 + 12 域） | 2026-11-29 | GPUI worktree `feat/v4.11-v410-sync-and-desktop-seal` | `V3 capability gate passed: protocol_rev=2, domains=12 (System, Session, Command, Shell, Marketplace, Config, Account, Pairing, Gitx, Fs, ToolCatalog, Workspace), bridge.rs=462 lines` | PASS |
| D0-4 | GPUI `cargo check --locked -j2` 全绿 + Cargo.lock 提交（后端 path 依赖 4.10.0） | 2026-11-29 | GPUI worktree @ `9748490`（lock 提交）→ 封板终验随 M-11（lock 4.11.0 联动重同步） | lock 内 `qaqh-core-vocab` 等 path 依赖版本提交；`--locked` 全仓 check 绿（D1-0 收官实测） | PASS |
| D0-5 | `timeline.rs` 补 `mcp_list`/`mcp_call` 中文摘要、图标（Blocks）、扩展分桶 | 2026-11-29 | GPUI worktree @ `9748490` | mcp 工具卡落地并随 D1-0/D1-1 提交；`cargo check` 绿（M-10/M-11 复验） | PASS |
| D0-6 | `settings_ui.rs` `"RingingV2 契约"` → `"RingingV3 契约"` + `terminal.rs`/`terminal_panel.rs` 注释同步 | 2026-11-29 | GPUI worktree @ `9748490` | `rg RingingV2 crates/` == 0（本窗口复测） | PASS |
| D0-7 | 最小联通冒烟：GPUI 起 daemon → 握手绿灯 → 一轮对话三路增量无复读/乱序 | — | — | 真窗口人工联调项（机器面握手等价验证见 M-11 + 指纹单源说明） | 未验（需真窗口） |

## 三、D1-1 工具卡直通与遗留收口

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D1-1-1 | `activity_snapshot_is_event_driven_with_monotonic_seq` | 2026-11-29 | 后端 worktree @ `bf46a257` | 红→绿全绿：registry 级（真实 spawn 路径，cells 单权威/seq 单调/卸载无残留，旧实现 seq 恒 0 必红）+ session_loop 级 7 迁移全序列（Running/WaitingUser/Running/Idle/Running/Cancelling/Idle，旧实现无 WaitingUser/Cancelling 发射点必红）；`qaqh-agent-runtime --lib` 102 绿 + `qaqh-runtime --lib` 71 绿。诚实偏离：spec ≤10 行薄接线口径，session_loop.rs 实增 33 行（589→622，千行内），超出的 ~7 行为 cancel_turn 内联 EmitActivity 正确性修复（Cancelling 不得排在终态 Idle 之后），理由见提交 `bf46a257` | PASS |
| D1-1-2 | `todo_item_view_single_shape_end_to_end` + `rg "struct TodoItemView" crates/` 仅 core-vocab 一处 | 2026-11-29 | worktree @ `aef97d34` | rg 实测仅 `qaqh-core-vocab/src/domain.rs:344` 一处；v3_view 直通反证 + ringing-v3 postcard round_trip 绿；四处重复定义物理清剿 | PASS |
| D1-1-3 | `json_face_vocab_enums_are_snake_case` + core-vocab 零 `serde_json` | 2026-11-30 | main（28 枚举 rename_all） | golden 表驱动 31 断言迁入 `qaqh-tool-core::v2::tests` 后全绿；`v3-ci.yml` `crates/qaqh-core-vocab` `serde_json` 扫描 0 命中且 `cargo tree -e normal,build -p qaqh-core-vocab` 恒零 `serde_json`。SQLite 旧 PascalCase 行 Fail-Closed 拒绝——**联调前删本机旧库重跑**（ADR-0050 附录 A） | PASS |
| D1-1-4 | `apply_patch_engine_scenarios` 全绿（015 归档） | 2026-11-29 | worktree | fixture 更名 + expected/ 置空 + runner 零改动（`fails` 命中既有 expects_error）；差异登记 README「QAQH Fail-Closed divergence」+ ADR-0050 附录 B（否决上游部分成功残留语义） | PASS |
| D1-1-5 | 子代理三处止血红→绿（fork 保 `parent_session_id` + sealed 子会话跳过早熟 Completed 推送 + `unload_idle_sessions` 跳过在飞子代） | 2026-11-29 | worktree | `subagent_handoff_successor_stays_under_parent` / `sealed_child_completed_does_not_retrigger_parent`（含未封箱对照） / `unload_idle_parent_with_running_child_skips_unload`（含双侧闲置恢复对照）全绿。配套修复：registry 冷投影 fallback 名 lowercase（ULID 大写非法 segment，handoff 后继 spawn 当场失败）。旧实现三处必红 | PASS |
| D1-1-6 | GPUI 消费 `tool.view`/`tool.failure` + `collect_blob_hashes` 补扫 + `ImageArtifact` 渲染 | 2026-11-30 | GPUI main | timeline.rs 17 变体 detail 消费 + `ImageArtifact` 经 `qaqh_gpui_render::media::preview` 渲染 Blob 图片 + `tool_failure_body` 纯失败卡投影 + `store.rs` 六类 view 补扫 + todos_from TodoStatus 匹配；RingingV3 标签修正（`SessionActivity.seq/updated_at` 属 runtime JSON `/activity` 面，已于 D1-1-1 接通；GPUI 纯 V3 消费 `SessionSummary`/`ActivityChanged`） | PASS |

## 四、D1-2 OS 级 OOM 免疫

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D1-2-1 | `linux_daemon_launch_escapes_parent_cgroup_when_systemd_available` | 2026-11-30 | 后端 main（systemd 用户会话实机） | discovery 级红→绿：产物断言 `--user`/`--quiet`/`--unit=qaqh-daemon-*`/`OOMPolicy=continue`/`KillMode=process`/`--setenv=QAQH_DATA_DIR=*`/`--setenv=PATH=*` 且不含 `--scope`；探测不可用 → `None` → 直接 spawn 回退；`try_launch_transient_service` 实测等待 `systemd-run` 退出码并在非零退出时回退直 spawn；`collect_daemon_passthrough_env` 覆盖 `QAQH_*`/`PATH`/代理/模型 provider 凭据白名单。`qaqh-client --lib` 29 绿 | PASS |
| D1-2-2 | `linux_exec_child_raises_oom_score_adj_without_root` | 2026-11-29 | 后端 worktree | 真实派生 `sleep 30` 子进程 + `attach_child` → 实读 `/proc/<pid>/oom_score_adj` ≥500（继承值断言 <500 红证明前提）；拆掉 `raise_oom_score_adj` 必红；零 sudo | PASS |
| D1-2-3 | `exec_memory_limit_kills_only_child_and_reports_oom_failure_card`（分层 A/B） | 2026-11-29 | 后端 worktree（实机 systemd） | 分层 A：`classify_oom` 表驱动红→绿（4 无证据组必 None + 3 归因闭集）+ v2 `ExecCommandTool`/`WriteStdinTool` OOM fact → 纯净 `Err(ToolFailure{Resource, resource_oom_killed, retryable, ResourceOom detail, recovery_hint})`（拆掉 v2 分支必红）。分层 B：真实 scope（MemoryMax=64MiB + MemorySwapMax=0 + 无 `--collect`）跑 192MiB 超限分配 → 仅子进程被杀（同 manager 幸存命令 `printf alive` 完好）+ `systemctl show` 归因 `Result=oom-kill`/峰值达限 + v2 出口真实失败卡 + `release()` 后 `reset-failed` 零新增残留（差集断言）。实测留痕：MemoryHigh 节流使匿名页（无 swap 可回收）陷入直接回收活锁、永达不了 MemoryMax——反证刻意不设 High；bash 命令替换丢弃 null 字节——`tr` 转非零后确定性触达 | PASS |
| D1-2-4 | `exec_poll_appends_on_demand_resource_telemetry_without_polling_thread` | 2026-11-29 | 后端 worktree | 长跑 `sleep 3` 轮询返回含冻结格式 `[resource] tree_rss=N.NNGiB (peak=…, host_avail=…) elapsed=Ns`（正则校验 GiB 两位小数）；线程守卫 `/proc/self/task/*/comm` start/poll 前后剥除既有 `exec-watch-*`/`exec-read-*` 后集合恒等（后台轮询线程实现必红）；`TelemetrySample::format_line`/`should_emit` 触发闭集单测（Yielded 必发/高水位发/地板发/常态静默） | PASS |
| D1-2-5 | 机器验证套件（spec §9） | 2026-11-30 | main @ 4.11.0 复审整改 | `cargo test --locked -j2`：qaqh-client 29 绿 / qaqh-process-tools 98 绿 / qaqh-config 22+47 绿 / qaqh-tool-core 62 绿 / qaqh-core-vocab 25 绿 / qaqh-ringing-v3 19 绿；`cargo check --workspace --all-targets`（Linux）与 `qaqh-process-tools --tests`（Windows）EXIT=0 | PASS |
| D1-2-6 | 上帝文件纪律核算（诚实偏离登记） | 2026-11-30 | — | `manager.rs` 全文 2158 行（较 `54761896` 的 2148 行净增 10 行，含提取 `spawn_pty_or_pipe` 与 `finalize_session` 脱锁，仍 >1000 行管制线）；`service.rs` 1455 行（启动初始化与热重载复用同一 `apply_exec_resource_guard` 助手）；`resource_guard.rs` 独立子模块约 1000 行（含单测）。压到 ≤1000 需拆分 exec 生命周期本体（建议 v4.12+ 收口） | PASS（偏离已登记） |

## 五、D1-3 真窗口端到端清单

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| W-01 | 多轮流式中文正文/思考/工具参数（无复读、无乱序、tok/s 正常） | — | — | GPUI 真窗口人工联调项（本窗口仅机器面：D1-0 冒烟 + 握手机器验证绿） | 未验（需真窗口） |
| W-02 | 长对话向上分页与 `timeline_epoch` 截断一致性 | — | — | 同上 | 未验（需真窗口） |
| W-03 | 并行只读工具波次卡、写工具串行互斥、失败脱敏卡 | — | — | 机器面：D1-1-6 GPUI 消费面编译绿 + `ToolFailureView` 5 字段形状不变（V3 指纹不受影响）；真窗口交互未验 | 未验（需真窗口） |
| W-04 | 文件变更 diff 面板与代码行差统计 | — | — | 同上 | 未验（需真窗口） |
| W-05 | 权限审批弹窗、Ask 表单交互、Hook 阻断提示 | — | — | 同上 | 未验（需真窗口） |
| W-06 | 内置 PTY 终端流式输出与窗口 resize | — | — | 同上；另 PTY + scope 组合语义为 ADR-0051 风险 1 实测项 | 未验（需真窗口） |
| W-07 | 32 MiB `exec` 洪峰泄洪闸（8 GiB 宿主机无卡死、无 OOM） | 2026-11-29 | 机器面 | `spill_gate_tests::real_high_yield_process…` 实进程洪峰绿（v4.10 既有 + 本窗口回归通过）；真窗口未验 | 部分（机器面 PASS / 真窗口未验） |
| W-08 | 重型 `node`/`cargo` 内存压测（护栏精准点杀 + 纯净失败卡） | 2026-11-29 | 机器面（等价反证） | D1-2-3 分层 B：真实 scope 64MiB `MemoryMax` + `MemorySwapMax=0` 跑 192MiB 超限 → 仅子进程被杀 + `Result=oom-kill` 归因 + v2 纯净失败卡 + 幸存命令完好；`[resource]` 遥测格式反证绿（D1-2-4）。生产默认 `MemoryHigh≈4.6GiB + MemorySwapMax=512MiB` 对纯匿名页是否存在回收抖动/活锁及真窗口 GPUI→daemon 全链路压测均未实机验证 | 部分（机器面 PASS / 真窗口未验） |
| W-09 | 图片 Blob 外置上传与工具产出图片渲染 | — | — | GPUI `timeline.rs` 已接入 `ImageArtifact` Blob 图片渲染（`media::preview`）+ `store.rs` 预取；真窗口人工联调未验 | 未验（需真窗口） |
| W-10 | Handoff 封箱、开箱自动续推与会话血缘跳转 | — | — | 机器面：D1-1-5 三处止血红→绿；真窗口血缘跳转 UI 未验 | 部分（机器面 PASS / 真窗口未验） |
| W-11 | GPUI 关闭窗口后 `qaqh-daemon` 与在飞任务存活 | — | — | 设计面：层 1 瞬态 service（OOMPolicy=continue + KillMode=process）启动即返回、生命周期脱离调用方 cgroup（D1-2-1）；真窗口关窗实测未验 | 未验（需真窗口） |
| W-12 | Windows CI 矩阵 + 实机验收 | — | — | `v3-ci.yml`/`release.yml` 含 `windows-latest` 矩阵（本窗口未触发远端 run，结论未观测）；`qaqh-process-tools`（含 `resource_guard_windows.rs` + `--tests`）已通过本地 `x86_64-pc-windows-msvc` 交叉 `cargo check`，Windows 实机运行零验证；`sbx-win` preflight 未触 | 未验（无 Windows 实机 + CI 未观测） |
