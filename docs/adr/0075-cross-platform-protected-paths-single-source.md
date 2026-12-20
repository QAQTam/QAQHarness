# ADR-0075 跨平台受保护路径单一来源

- **状态**: 已采纳（未实施）
- **决策日期**: 2026-12-20
- **决策人**: 仓库所有者（2026-12-20 会话确认审计 r2 §6-3 与 §10 B4）
- **来源**: 审计 r2 §6-3、§10 B4/B12
- **关联条目**: P0-4、P0-5、P1-14

## 背景（HEAD `dd83a078`）

- P0-4：Linux `bwrap` / Landlock 路径不消费 `deny_write_paths` / `writable_files`（`core/crates/qaqh-sandbox/src/linux.rs:115-151`、`lib.rs:380-390,504-509` 附近；Windows 之外全仓无引用）。工作区可写时，沙箱内可篡改 `.git/hooks/*`、`.git/config`（`core.fsmonitor` / `core.sshCommand`）、`.qaqh/skills/*`，宿主下次运行 git 或加载 skill 即执行恶意代码。
- P0-5：Windows 只保护 `.git/hooks` 与 `.qaqh/skills`，且要求 `exists()`（`core/crates/qaqh-sandbox/src/sbx_map.rs:17-27`），漏 `.git/config`、`HEAD`、`refs` 与尚未创建的保护目录；`WRITE_MASK = FILE_GENERIC_WRITE` 不含 `DELETE` / `FILE_DELETE_CHILD` / `WRITE_DAC` / `WRITE_OWNER`（`win/acl.rs:31,36`），而可写根授予 `FULL_MASK (0x001F01FF)`。
- P1-14：自管理路径守卫（`core/crates/qaqh-tools/src/permission/permission.rs` 一带）漏 `qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()`；`permission.rs:625-630` 可见 `trusted_folders.json` 位于 `.qaqh/sessions/<id>/`。
- 平台各写一份清单会让保护范围继续分叉。

## 决策

1. 在跨平台 `qaqh-sandbox` 公共模块中维护**唯一**受保护路径清单常量；所有后端（Linux bwrap、Landlock、Windows AppContainer/ACL、ProjFS redirect，以及未来若采纳 MXC 的 policy 生成器）都必须从该清单派生规则，不得另写字面量清单（B12：受保护路径字面量只出现于该常量模块）。
2. 清单至少包含：`.git`（整体，或至少 `config` / `hooks` / `HEAD` / `refs` / `info`）、`.qaqh/`（含 skills 与信任文件）、`qaqh.db`、`trusted_folders.json`、`workspace-hook-trust-v1.json`、`sessions_dir()`。
3. 禁止以 `exists()` 决定是否保护；路径不存在时使用占位（Linux 在可写 bind 之后追加 `--ro-bind` 或 `--tmpfs`；Windows 预创建并挂 Deny，或在 merge 阶段拦截）。
4. Windows Deny 掩码 ⊇ `FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER`；可写根的 Allow 掩码不得包含 `WRITE_DAC` / `WRITE_OWNER`。
5. 路径包含关系按组件比较，空集合判为不在范围（B5，P2-5）。

## 被否决方案

- **平台各自维护清单**：P0-5 / P1-14 的分叉就是现状。否决。
- **只保护当前已存在的目录**：攻击者可在首次执行前创建目录 / 文件，等价于不保护。否决。
- **用"折叠 `..`"而非"拒绝含 `..` / `.` 的路径"来做包含判断**：在 junction / 重解析点存在时折叠结果与真实文件系统不一致（B5），且会把攻击者构造的路径合法化。否决。

## 后果

- 包 B 与包 C 都必须先落清单模块及与 `exists()` 无关的占位机制；两边不得新增受保护路径字面量。
- 清单范围扩大到 `.git/config`、`qaqh.db` 等会改变现有 Windows 自检 / 集成测试的预期（P0-5 与 P2-11 必须同一个 PR 收紧"拒绝成功"判定）。
- 若采纳 MXC，清单仍需存在并作为策略输入；保护语义以 MXC 能否只读覆盖清单为准（见 MXC 研判 ADR）。
- CI 需新增"受保护清单字面量唯一"守卫，并证明加回一处违规会变红。
