# SPEC: D1-3 — Linux/Windows 真窗口全清单联调与 `4.11.0` 桌面封板

> **所属阶段**：`v4.11` 第 4 棒（收官） · **前置要求**：`D1-0`/`D1-1`/`D1-2` 全绿 · **下游交付**：`v4.12`–`v4.15` 反腐清场
> **本切片职责**：执行真窗口端到端验收清单（每项实测留痕）、跑计划 §四扩展机器验收脚本、执行 `4.11.0` 封板动作。
> **总计划**：[V4_11_EXECUTION_PLAN.md](../../V4_11_EXECUTION_PLAN.md) §三 `D1-3` / §四。

---

## 1. 验收日志制度（诚实交付载体）

新建 `docs/v4.9-4.11/V4_11_ACCEPTANCE_LOG.md`，每项按固定模板登记：

```markdown
| # | 清单项 | 日期 | 环境 | 证据（测试名 / 日志摘录 / 截图路径） | 结论（PASS / FAIL / 未验） |
```

纪律：
- **未验项必须如实登记并写明原因**（宪法 #13 零幻觉）；未验项同步汇入 ADR-0050「未验范围」与 ADR-0051 的对应登记位；
- FAIL 项回溯到对应切片（D1-0/1/2）修复后复测，禁止带病封板；
- `cross_root_isolation` 判失败前先空载复跑（交接文档 §6 时序敏感提示）。

## 2. 真窗口端到端验收清单（承计划，逐项编号便于留痕）

1. 多轮流式中文正文 / 思考 / 工具参数（无复读、无乱序、tok/s 正常）——依赖 D1-0 热修 + D1-0 冒烟证据可复用；
2. 长对话向上分页与 `timeline_epoch` 截断一致性；
3. 并行只读工具波次卡、写工具串行互斥、失败脱敏卡（`ToolFailureView` 无内部栈泄漏；D1-1 直通消费联测）；
4. 文件变更 diff 面板与代码行差统计；
5. 权限审批弹窗、Ask 表单交互、Hook 阻断提示；
6. 内置 PTY 终端流式输出与窗口 resize；
7. 32 MiB `exec` 洪峰泄洪闸（8 GiB 宿主机无卡死、无 OOM）；
8. **重型 `node`/`cargo` 内存压测**（D1-2 核心验收）：触发护栏时仅杀编译子进程、GPUI 窗体与 daemon 零连坐、LLM 收到纯净 `resource_oom_killed` 失败卡与降级 hint；未触 OOM 的长跑/高水位轮询出现 `[resource]` 遥测行（GiB 两位小数）；
9. 图片 Blob 外置上传与工具产出图片渲染（含 `ToolArtifactView::ImageArtifact`）；
10. Handoff 封箱、开箱自动续推与会话血缘跳转；
11. GPUI 关闭窗口后 `qaqh-daemon` 与在飞任务存活（D1-2 层 1 反连坐正向验收）；
12. `windows-latest` CI 矩阵 + Windows 实机验收（Named Pipe + `sbx-win` preflight + Job Object 护栏）。无 Windows 实机时：CI 结论如实登记，实机项标「未验」。

## 3. 机器验收脚本（封板前必全绿，承计划 §四并覆盖 D1-0..D1-2 回归）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 后端全目标与核心套件（覆盖 D1-0 旧库门禁、D1-1 词表/场景、D1-2 进程护栏反证）
cargo check --locked -j2 --workspace --all-targets
cargo test --locked -j2 -p qaqh-core-vocab -p qaqh-ringing-v3 -p qaqh-tool-core -p qaqh-config
cargo test --locked -j2 -p qaqh-session --test schema_v11_to_v12
cargo test --locked -j2 -p qaqh-workspace --test apply_patch_engine_scenarios
cargo test --locked -j2 -p qaqh-client --lib
cargo test --locked -j2 -p qaqh-process-tools --lib
cargo test --locked -j2 -p qaqh-agent-runtime --lib
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture

# 2. 姐妹仓契约与编译门禁
python3 ../qaqh-gpui/scripts/check-capabilities.py
cargo check --manifest-path ../qaqh-gpui/Cargo.toml --locked -j2 -p qaqh-gpui-wire
```

脚本输出逐条登记入验收日志（`--test-threads=1` 与 `-j2` 资源纪律不得放宽）。

## 4. 封板动作（顺序冻结）

1. **版本递增**：根 `Cargo.toml:85` `4.10.0` → `4.11.0` + 本仓 `Cargo.lock` 同步 + `../qaqh-gpui/Cargo.lock` 同步（path 依赖版本联动）；
2. **握手终验**：双仓 `PROTOCOL_REV = 2` + 指纹运行值比对绿灯（D1-1 wire 变化后的最终指纹为封板指纹，登记进验收日志）；
3. **文档收口**：
   - ADR-0050「未验范围」逐项写关闭说明（关闭 = 验收日志条目引用；未关闭项保持登记并注明去向）；
   - ADR-0051 状态「已采纳（待实施）」→「已采纳（已实施）」，附实施记录小节；
   - 计划 §五台账四行全部翻绿并填双仓提交 SHA；
4. **合入**：审核通过后 `--no-ff` 合入双仓 `main`（后端 `test/v4.11-desktop-qa-and-oom-guard`、GPUI `feat/v4.11-v410-sync-and-desktop-seal`）；提交遵守宪法 #17 署名规范；
5. **清理**：删除双仓 `*-wt-v4.11` worktree；
6. **开启 v4.12**：进入 [V4_12_TO_V4_15_REFORM_PLAN.md](../../../v4.12-4.15/V4_12_TO_V4_15_REFORM_PLAN.md)。

## 5. 越界停机条件

1. 清单项 8（OOM 压测）出现 GPUI/daemon 连坐 → 封板冻结，回 D1-2 根治；
2. 机器脚本任一红 → 封板冻结；
3. Windows CI 与实机结论不一致 → 以实机为准上报裁决，禁止 CI 绿灯掩盖。
