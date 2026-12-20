# ADR-0076 Windows 隔离路线：AppContainer 为上线前提（MXC 探究待裁）

- **状态**: 已被 [ADR-0080](0080-windows-mxc-execution-layer-and-linux-freeze.md) 取代（未实施，不执行）· 2026-12-20；保留为被否决路线记录
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（审计 r2 §9 决策④ / ④-a / ④-b / ④-c；④-b、④-c 由所有者授权复审者代决）
- **来源**: 审计 r2 §9、§10 B8、§11
- **MXC 研判处**: 三路研判已完成（见 [ADR-0079](./0079-mxc-windows-execution-layer-conditional-proposal.md)）；所有者已选择 MXC 路线，本 ADR 被 ADR-0080 取代。
- **关联条目**: P0-5、P0-6、P0-8、P1-3、P1-11、P3-4、P3-7

## 背景

- 审计 r2 判定：Windows `WindowsToken` 单独模式只有写隔离、无读隔离与网络隔离，且存在 P0-5 / P0-6 / P0-8 等缺口；所有者已决定不再以"仅写隔离"上线（§9 决策④）。
- `core/crates/qaqh-sandbox/src/capability.rs:83-93`：未自检时 `cached_write_isolation_verified().unwrap_or(true)` 把写隔离当作已验证；`WindowsToken` 仍是后端候选。UI 在从未自检或 `elevated` 时仍显示"写隔离：已实测"（P1-11）。
- 审计 §11 记录了 2026-12-20 启动的 MXC 调研（状态：探究中，未决策、未实施）；所有者于 2026-12-20 会话指示**优先采用成熟的 MXC 项目**。若 MXC 的 S1–S6 全通过且 P0 相关边界满足，将另立 ADR 取代本 ADR 的 ④ / ④-a / ④-b / ④-c 与 ADR-0077 的 ACL ledger 决策；在裁决前本 ADR 保持有效。

## 决策

1. Windows 上线沙箱 = AppContainer（读隔离 + 网络隔离）+ 现有写隔离（ACL / 可选 ProjFS redirect）。`WindowsToken` 单独存在时**不得**被报告为"沙箱已生效"。
2. AppContainer 默认空能力集（不含 `internetClient` / `privateNetworkClientServer`）；开网审批通过后才附加网络能力，且只作用于本次进程。
3. 读隔离：除系统目录外，用户目录默认不可读；工作区、`readable_roots`、配置声明的工具链目录（如 `%USERPROFILE%\.cargo`、`%APPDATA%\npm`）通过 ACL 授予 AppContainer SID 读权限；`~/.ssh`、浏览器配置、凭据目录**永不**授予。
4. ACL 生命周期：每条授给 AppContainer / cap SID 的 ACE 都写入原子 ledger，并在会话结束或启动自愈时通过 `revoke_ace` 回收（见 ADR-0077）。
5. loopback：默认接受 AppContainer 的 loopback 隔离，**不做** `CheckNetIsolation` 豁免。需要访问宿主 localhost 的长驻服务（如 `npm run dev`）走现有提权执行审批，按单条命令授权（受 ADR-0074 约束）；审批 UI 必须显式写明"此命令将在沙箱外运行"。若 D-0 预研发现严重影响日常开发，另开 ADR 重议，本轮不放宽。
6. LPAC：v1 采用普通 AppContainer，不用 LPAC；LPAC 记为"暂缓"，重启条件：普通 AppContainer 稳定运行一个版本周期，且出现需要屏蔽系统范围读取的具体威胁。
7. 零兼容（宪法第 2 条）：AppContainer 通过验收的同一窗口内，**物理删除** `WindowsToken` 单独模式，包括 `SandboxBackend::WindowsToken` 枚举变体、restricted token / cap SID 写隔离平面中不再被 AppContainer 复用的代码、对应 preflight 分支、`sbx_bypass.rs:475` 硬编码（P3-3）。`WindowsRedirect`（ProjFS）只有在重建为"ProjFS 视图授权给 AppContainer SID"后才能保留，不能在同一窗口完成重建就一并删除。AppContainer 不可用时唯一出口是 fail-closed（拒绝 / 转审批），**禁止**回退到任何其他 Windows 后端。
8. 预研先于实现：D-0 必须验证 ① ConPTY 与 AppContainer 的兼容性；② ProjFS 虚拟化根目录对 AppContainer SID 的 ACL；③ cargo / node / git / python 在 AppContainer 下需要哪些读授权。结论回填下方"预研结果"后方可实施。

## 被否决方案

- **继续以 `WindowsToken` 仅写隔离模式上线**：所有者决策明确否决（拖延太久，不再以"仅写隔离"上线）。
- **保留 `WindowsToken` 作为 AppContainer 失败时的回退**：违反零兼容与 fail-closed（宪法第 2、3 条）。否决。
- **为 loopback 做 `CheckNetIsolation` 豁免**：需要管理员权限且是持久、全局的系统配置，等于打开访问宿主所有 localhost 服务的横向移动通道。否决（所有者授权复审者 2026-12-20 代决）。
- **v1 采用 LPAC**：普通 AppContainer 已挡住用户目录凭据读取；LPAC 额外收益小，却要逐一补 COM / 注册表 / 加密 API / 工具链能力，会把已拖延的 AppContainer 进一步拉长。暂缓（非永久否决）。

## 预研结果（待补）

- [ ] ConPTY × AppContainer
- [ ] ProjFS 根目录 × AppContainer SID 的 ACL
- [ ] 工具链（cargo / node / git / python）读授权清单
- [ ] loopback 实际行为与提权路径可用性（只确认，不豁免）

## 后果

- Windows 发布阻塞项：AppContainer 接通（B8）+ ACL ledger 回收（ADR-0077）+ `WindowsToken` 物理删除（包 D）；P3-4 升为 P1。实施前不得声称"Windows 沙箱已生效"。
- 需要 D-0 预研产物与 D-1–D-5 反证；`WindowsToken` 删除后 B12"Token 后端处决"守卫变绿。
- **与 MXC 探究的关系**：若 MXC 通过 S1–S6 并被采纳，新 ADR 将显式取代本 ADR 与 ADR-0077，Windows 发布阻塞项由"包 D：自研 AppContainer + ACL 台账"改为"包 D'：接入 MXC + 物理删除旧后端"；否决理由若成立则回写本 ADR，按上述决策执行。
