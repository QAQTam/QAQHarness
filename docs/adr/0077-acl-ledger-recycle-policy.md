# ADR-0077 ACL ledger 回收策略：接线而非删除

- **状态**: 已被 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 取代（未实施，不执行）· 2026-12-20；MXC 路线不再修改宿主 DACL，不保留 ACL ledger
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（审计 r2 §9 决策④：ADR⑤ 必须选"接线"）
- **来源**: 审计 r2 §6-5、§10 B8；P3-7
- **关联条目**: P1-12、P3-7

## 背景

- `core/crates/qaqh-sandbox/src/win/acl.rs` 的 `revoke_ace` / `restore_dacl_from_sddl` 当前未接线；`sddl_snapshot_roundtrip_restores_dacl` 是已知红灯（审计 r2 P3-7）。
- `ledger` 只写不读；AppContainer / `readable_roots` / `capabilities` / `writable_registry_keys` 目前零接线（`win/sidstore.rs:88-89` 调用 `appcontainer::container_name` / `ensure_profile`，该路径是否生产可达待复核；审计 r2 已指出 r1 的"AppContainer 零生产接线"不完全准确）。
- AppContainer 路线下，每条授予 AppContainer / cap SID 的 ACE 都会改变工作区 / 工具链目录的 ACL；会话结束或宿主崩溃后不回收会持续扩大可读面。
- 宪法第 2 条禁止长期保留死代码；审计 §9 决策④要求 ledger 回收必须"接线"。

## 决策

1. `revoke_ace` / `restore_dacl_from_sddl` 与 ledger 读路径在本轮**接成生产路径**，不得删除或 `#[ignore]`。
2. ledger 写入原子化（临时文件 + rename），设置条数 / 大小上限；写入失败必须使授权失败（fail-closed）。
3. 会话结束经 ledger 回收 ACE 至基线；宿主异常退出后由启动自愈按 ledger 回收残留 ACE；回收结果与失败进入日志 / 审计，可观测。
4. `sddl_snapshot_roundtrip_restores_dacl` 红灯必须修真绿（红→绿证据），不得屏蔽。
5. 若 MXC 被采纳，本 ADR 随 ADR-0076 一并被取代；但"每条授予的权限都可回收且有可验证证据"这一责任必须在替代 ADR 中显式承接，不能因换后端而消失。

## 被否决方案

- **删除 ledger / revoke 死代码**：所有者已决策"接线"；且无回收的 AppContainer ACE 会累积读授权。否决。
- **只依赖进程退出 / 系统回收**：宿主崩溃后 ACE 残留，下次会话仍可读，无证明。否决。
- **只写 ledger 不读**：现状，无法回收。否决。

## 后果

- 包 D 必须包含 D-3 ACL 生命周期用例（会话后 ACE 回到基线；宿主强杀后的启动自愈；写入中断后 ledger 仍可解析）。
- ledger 的原子写、上限与失败升级进入验收；`restore_dacl_from_sddl` 红灯修复需附红→绿输出。
- 在 MXC 结论前，本 ADR 为 Windows 路线的有效决策；若 MXC 采纳，需在新 ADR 中明确替代与旧代码删除。
