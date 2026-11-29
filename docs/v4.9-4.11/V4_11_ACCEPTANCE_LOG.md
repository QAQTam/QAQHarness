# V4.11 验收日志（`D1-3` 诚实交付载体）

> 依据 [V4_11_EXECUTION_PLAN.md](V4_11_EXECUTION_PLAN.md) §三 `D1-3` 与 [D1-3 spec](specs/v4.11/D1-3-desktop-acceptance-and-v4110-seal.spec.md) §1 建立逐项登记制度：未验项必须如实登记并写明原因（宪法 #13）；FAIL 项回溯对应切片修复后复测。

登记模板：`| # | 清单项 | 日期 | 环境 | 证据（测试名 / 日志摘录 / 截图路径） | 结论（PASS / FAIL / 未验） |`

---

## 一、机器验收脚本（D1-3 spec §3，封板前必全绿）

| # | 脚本 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| M-01 | `cargo check --locked -j2 --workspace --all-targets` | — | — | — | ⬜ |
| M-02 | `cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-config` | — | — | — | ⬜ |
| M-03 | `cargo test --locked -j2 -p qaqh-session --test schema_v11_to_v12` | — | — | — | ⬜ |
| M-04 | `cargo test --locked -j2 -p qaqh-workspace --test apply_patch_engine_scenarios` | — | — | — | ⬜ |
| M-05 | `cargo test --locked -j2 -p qaqh-client --lib` | — | — | — | ⬜ |
| M-06 | `cargo test --locked -j2 -p qaqh-process-tools --lib` | — | — | — | ⬜ |
| M-07 | `cargo test --locked -j2 -p qaqh-agent-runtime --lib` | — | — | — | ⬜ |
| M-08 | `cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1` | — | — | — | ⬜ |
| M-09 | `cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture` | — | — | — | ⬜ |
| M-10 | `python3 ../qaqh-gpui/scripts/check-capabilities.py` | — | — | — | ⬜ |
| M-11 | `cargo check --manifest-path ../qaqh-gpui/Cargo.toml --locked -j2 -p qaqh-gpui-wire` | — | — | — | ⬜ |

## 二、D1-0 双仓基线对齐

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D0-1 | 流式真增量热修已合入（`main @ 677ca1cf`，spec §1 勘察） | 2026-11-29 | 后端 main | spec §1 基线表留痕 | PASS |
| D0-2 | 旧库（`schema < 20`）daemon Fail-Closed 拒绝：非零退出 + `QAQH_DB_UNSUPPORTED_SCHEMA` + 中文重建指引 + 旧库不篡改 | — | — | 红→绿：`qaqh-session --test schema_v11_to_v12` 文案断言（旧英文短句必红）；daemon 实测待登记 | ⬜ |
| D0-3 | GPUI `check-capabilities.py`（PROTOCOL_REV=2 + 12 域） | — | GPUI worktree | `protocol_rev=2, domains=12, bridge.rs=462 lines` | ⬜（待重跑留痕日期） |
| D0-4 | GPUI `cargo check --locked -j2` 全绿 + Cargo.lock 提交（后端 path 依赖 4.10.0） | — | — | — | ⬜ |
| D0-5 | `timeline.rs` 补 `mcp_list`/`mcp_call` 中文摘要、图标（Blocks）、扩展分桶 | — | — | — | ⬜（编译验证中） |
| D0-6 | `settings_ui.rs` `"RingingV2 契约"` → `"RingingV3 契约"` + `terminal.rs`/`terminal_panel.rs` 注释同步 | — | — | `rg RingingV2 crates/` == 0 | ⬜（编译验证中） |
| D0-7 | 最小联通冒烟：GPUI 起 daemon → 握手绿灯 → 一轮对话三路增量无复读/乱序 | — | — | — | ⬜ |

## 三、D1-1 工具卡直通与遗留收口

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D1-1-1 | `activity_snapshot_is_event_driven_with_monotonic_seq` | — | — | — | ⬜ |
| D1-1-2 | `todo_item_view_single_shape_end_to_end` + `rg "struct TodoItemView" crates/` 仅 core-vocab 一处 | — | — | — | ⬜ |
| D1-1-3 | `json_face_vocab_enums_are_snake_case` + core-vocab 零 `serde_json` | — | — | — | ⬜ |
| D1-1-4 | `apply_patch_engine_scenarios` 全绿（015 归档） | — | — | — | ⬜ |
| D1-1-5 | 子代理两处止血红→绿（handoff 保 `parent_session_id` + `unload_idle_sessions` 跳过非 Idle 子代） | — | — | — | ⬜ |
| D1-1-6 | GPUI 消费 `tool.view`/`tool.failure` + `collect_blob_hashes` 补扫 | — | — | — | ⬜ |

## 四、D1-2 OS 级 OOM 免疫

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| D1-2-1 | `linux_daemon_launch_escapes_parent_cgroup_when_systemd_available` | — | — | — | ⬜ |
| D1-2-2 | `linux_exec_child_raises_oom_score_adj_without_root` | — | — | — | ⬜ |
| D1-2-3 | `exec_memory_limit_kills_only_child_and_reports_oom_failure_card`（分层 A/B） | — | — | — | ⬜ |
| D1-2-4 | `exec_poll_appends_on_demand_resource_telemetry_without_polling_thread` | — | — | — | ⬜ |

## 五、D1-3 真窗口端到端清单

| # | 清单项 | 日期 | 环境 | 证据 | 结论 |
|---|---|---|---|---|---|
| W-01 | 多轮流式中文正文/思考/工具参数（无复读、无乱序、tok/s 正常） | — | — | — | ⬜ |
| W-02 | 长对话向上分页与 `timeline_epoch` 截断一致性 | — | — | — | ⬜ |
| W-03 | 并行只读工具波次卡、写工具串行互斥、失败脱敏卡 | — | — | — | ⬜ |
| W-04 | 文件变更 diff 面板与代码行差统计 | — | — | — | ⬜ |
| W-05 | 权限审批弹窗、Ask 表单交互、Hook 阻断提示 | — | — | — | ⬜ |
| W-06 | 内置 PTY 终端流式输出与窗口 resize | — | — | — | ⬜ |
| W-07 | 32 MiB `exec` 洪峰泄洪闸（8 GiB 宿主机无卡死、无 OOM） | — | — | — | ⬜ |
| W-08 | 重型 `node`/`cargo` 内存压测（护栏精准点杀 + 纯净失败卡） | — | — | — | ⬜ |
| W-09 | 图片 Blob 外置上传与工具产出图片渲染 | — | — | — | ⬜ |
| W-10 | Handoff 封箱、开箱自动续推与会话血缘跳转 | — | — | — | ⬜ |
| W-11 | GPUI 关闭窗口后 `qaqh-daemon` 与在飞任务存活 | — | — | — | ⬜ |
| W-12 | Windows CI 矩阵 + 实机验收 | — | — | — | ⬜ |
