# ADR-0084：`cap-std` 高危固定根边界试点与渐进解耦

- **状态**：已采纳（试点实施中）
- **日期**：2026-12-22
- **实施分支**：`security/cap-std-pilot`（worktree `../qaqh-wt-cap-std`）
- **基线**：`main@82fbcb5e`
- **关联**：修订 [ADR-0025](0025-mcp-default-on-and-third-party-compat.md) 对 `cap-std` 依赖面的“一刀切不引入”口径；对接 [v27_0_0_day1_cve_audit.md](../v27/v27_0_0_day1_cve_audit.md) 与 [ADR-0083](0083-v27-0-1-day1-cve-hotfix-batch1-2.md)

## 背景

在 `v27.0.1`（`ADR-0083`）修补了 C-01/C-02/C-03/C-06 等策略层漏洞后，高危固定根边界仍存在三类底层缺陷：

1. **Check-then-open TOCTOU**：先以 `symlink_metadata` / `canonicalize` / 词法前缀校验，再按路径字符串重开（`fs::File::open`、`fs::read_dir`、`fs::read_to_string`、`NamedTempFile::new_in`）。
2. **Windows NTFS Junction / Reparse Point 绕过**：全仓生产代码仅 `qaqh-config/src/platform.rs` 检查 `FILE_ATTRIBUTE_REPARSE_POINT (0x400)`，其余边界仅检查 `is_symlink()`，普通用户 `mklink /J` 即可创建。
3. **局部策略漂移**：`marketplace/installer.rs` 拷贝目录树不拒符号链接/目录联接且未校验 `market_relative_path` 越界；`fs_allowlist.rs` 无 symlink/reparse 检查；`v3_bridge/fs.rs` 维护的第二份自管理保护清单漏保 `workspace-hook-trust-v1.json`、`hooks/`、`siwc/chatgpt-auth.json`、`deepseek-account.json`。

## 决策

1. **局部精准引入，拒绝全仓一刀切**：
   - 在 `core/Cargo.toml` `[workspace.dependencies]` 声明 `cap-std = "4.0.3"` 与 `cap-tempfile = "4.0.3"`（最低锁定 `>= 4.0.3` 规避 `RUSTSEC-2026-0482` / `cap-primitives` 末尾斜杠逃逸漏洞）。
   - **仅对以下高危固定根边界 crate 开放**：`qaqh-skills`、`qaqh-engine`、`qaqh-core`。
   - **宪法边界保持不变**：`qaqh-protocol` 严禁引入 `cap-std`；`desktop/` 经 `qaqh-config` `default-features = false` 不受影响；`ignore::WalkBuilder`（`file_glob`/`grep_tool`）与固定宿主配置/状态路径维持现状。
2. **第一批试点与解耦靶点**：
   - **`qaqh-skills/src/lib.rs`**：根目录打开前校验 `symlink_metadata` + Windows `FILE_ATTRIBUTE_REPARSE_POINT`；子目录与 `SKILL.md` / 资源全部经 `cap_std::fs::Dir` 句柄打开，句柄上核验 `metadata` 与大小上限（消除先检后读 TOCTOU）。
   - **`qaqh-engine/src/service/fs_allowlist.rs`**：从 `QaqhService` 抽出独立的 `list_directory_within_root` / `read_file_within_root`，以 `cap_std::fs::Dir` 锚定允许根并拒绝越界 symlink/junction 与重解析点，便于单测解耦。
   - **`qaqh-engine/src/session_agent/prompt.rs`**：`read_agents_instructions` 改为打开工作区 `Dir` 后以受控句柄读取 `AGENTS.md`，并补齐 Windows `FILE_ATTRIBUTE_REPARSE_POINT` 校验。
   - **`qaqh-core/src/marketplace/installer.rs`**：`plan()` 通过 `cap_std::fs::Dir` 锚定 `market_root`，拒绝 `..` / 绝对路径 / 越界联接；`copy_dir_recursive` 改用双 `Dir` 句柄遍历拷贝，遇到符号链接、Windows reparse point 或非普通文件直接 Fail-Closed 拒绝。
   - **`qaqh-core/src/v3_bridge/fs.rs`**：工作区根锚定为 `cap_std::fs::Dir`，`Stat`/`List`/`ReadRange`/`Write` 全部相对句柄操作；原子写改用 `cap_tempfile::TempFile::new(&parent_dir)` + `sync_all` + `replace`（保留 Unix 模式位）；同步补齐自管理保护清单漏项（`workspace-hook-trust-v1.json`、`hooks/`、`siwc/chatgpt-auth.json`、`deepseek-account.json`）。
3. **验证纪律**：采用**红→绿反证**——在迁移生产代码前先提交安全回归测试（含 Windows `mklink /J` NTFS Junction 用例），记录旧 `std::fs` 实现失败（红），再切换 `cap-std` + `cap-tempfile` 验证转绿。

## 被否决方案

- **全仓所有 `std::fs` 一次性替换成 `cap-std`**：否决——`read`/`write`/`edit`/`delete` 审批后需支持跨根绝对路径，`ignore::WalkBuilder` 与 `grep-searcher` 生态不兼容，低价值配置/状态路径 churn 极大。
- **仅靠 `cap-std` 删除全部策略检查**：否决——`cap-std` 不感知 `.git`/`.qaqh` 控制面、`secrets.toml`/自管理清单、8.3 短名、ADS 与 `stale_file` 哈希；策略层与能力句柄层职责正交、缺一不可。

## 验证证据（红→绿，Windows 宿主机实测）

| 靶点 | 红灯（修复前） | 绿灯（修复后） |
|---|---|---|
| `qaqh-engine::service::fs_allowlist::tests` | **FAIL**：`read_and_list_reject_junction_escape_windows` 经 NTFS Junction 读出根外 `secret.txt` | **2/2 passed**（0.04s） |
| `qaqh-core::marketplace::installer::tests` | **FAIL**：`install_rejects_junction_escape_in_skill_tree_windows` 经 NTFS Junction 将根外 `secret.txt` 拷入 `.qaqh/skills/` | **5/5 passed**（0.12s，含 `plan_rejects_parent_traversal_source`） |
| `qaqh-core::v3_bridge::fs::tests` | **FAIL**：`self_administration_paths_are_blocked_but_session_workspaces_are_not` 漏保 `security/workspace-hook-trust-v1.json` | **4/4 passed**（0.11s，原子写改走 `cap_tempfile::TempFile::replace`） |
| `qaqh-skills` | `junction_skill_root_and_subdir_are_rejected_windows` 在 Rust nightly `2026-12-02` 上基线已过；迁入 `cap-std` + 根入口去尾 `/` 消除 TOCTOU | **7/7 passed**（0.18s） |
| `qaqh-engine::session_agent::prompt::tests` | 基线已过，迁入 `Dir` 消除 `AGENTS.md` TOCTOU | **10/10 passed**（0.12s） |
| `qaqh-config::platform::data_root_tests` | 单源收口 `strip_trailing_separators` + `reject_link_or_reparse`（先剥尾 `/`、`\` 再 `symlink_metadata` + `0x400`） | **7/7 passed**（0.10s，含尾 `\` junction 拒绝） |
| `qaqh-core::marketplace::` | `plugin_pkg.rs` 去 `.unwrap_or(false)` Fail-Open + 剥尾 `/` | **29/29 passed**（0.38s，含 `probe_rejects_trailing_slash_junction_windows`） |
| `qaqh-tools::process::exec::mxc_tests` | `mxc_support.rs::resolve_cwd` 补剥尾 `/` + `reject_link_or_reparse` | **10/10 passed**（16.17s） |
| `qaqh-tools::file::apply_patch_engine::tests` | **FAIL**：`missing_dir_followed_by_parent_traversal_is_rejected`（`missing/../src` 被静默折成 `src` 覆盖文件）；另补多级缺失父目录 junction 与 junction cwd 歧义 `..` 测试（对齐 Codex `e3e5ad2847` / `658c5dcb97`） | **17/17 passed**（0.30s）+ `codex_apply_patch_conformance` **8/8 passed**（0.07s） |
| `qaqh-tools::permission::trust_roots::tests` | **FAIL**：`sessions_dir()`（`data_dir/sessions`）未被保护（原误写 `data_dir/workspace/sessions`），另漏 `hooks` / `siwc` / `deepseek-account.json` | **1/1 passed** |
| `qaqh-tools::workspace::web::tests` | **FAIL**：`persist_output_reports_error_instead_of_swallowing`（写失败被吞并伪报 `[saved to ...]`） | **1/1 passed**（0.03s） |
| `qaqh-gpui-session::code_panel::tests` | 静态核查 `resolve_safe_text_file` 绝对路径跳过 `root` 校验 | **6/6 passed**（0.01s，含绝对路径越界拒绝与 UNC 预拦截） |

### 依赖变化诚实登记
- `core/Cargo.lock` 新增 19 个传递包，关键安全版本：`cap-std 4.0.3`、`cap-primitives 4.0.3`（规避 `RUSTSEC-2026-0482`）、`cap-tempfile 4.0.3`；另附带引入 `windows-sys 0.101.0`、`io-lifetimes 2.0.4/3.0.2`、`rand 0.9.5` 等。
- `qaqh-protocol` 与 `desktop/` 对 `cap-std`/`cap-tempfile` 保持 **0 引用**（`desktop` 仅修改 `code_panel.rs`，零新增依赖）。

## 修订记录：2026-12-30 `qaqh-skills` 按 `SkillScope` 区分一级链接信任边界

- **背景**：Windows 上 `deveco-cli` / `npx skills` 等工具将全局技能以 NTFS Junction（`FILE_ATTRIBUTE_REPARSE_POINT`）安装进 `~/.agents/skills/*` 与 `~/.claude/skills/*`（本机实测 `~/.agents/skills` 65/65、`~/.claude/skills` 64/64 均为 Junction），导致此前统一拒绝子目录重解析点的策略静默丢弃全部全局技能。
- **决策**：仅对 `discovery_roots_with_home` 返回的用户主目录根（`SkillScope::User`：`~/.qaqh/skills`、`~/.agents/skills`、`~/.claude/skills`、`~/.codex/skills`）允许 **depth-0 一级技能子目录**为 symlink/Junction，经 `fs::canonicalize` + 复用单源 `qaqh_config_schema::platform::{strip_verbatim, unc_to_legacy}`（避免 Windows `\\?\` 前缀触发 `permission.rs::suspicious_path_syntax` 高危误报）+ `is_link_or_reparse_std` 校验目标为真实目录后，以 `cap_std::fs::Dir` 重新锚定在解析后的真实目录上；`absolutize()` 同步剥离 `\\?\`，`metadata.path` 与 `SkillResourceSource::Disk.absolute_path` 均回传规范化的普通真实路径（无新增外部依赖，仅新增同仓 `qaqh-config-schema` 路径依赖）。
- **保持不变的边界**：
  - 技能根目录本身（含 `~/.agents/skills`、`~/.claude/skills`）仍拒绝 symlink/reparse point。
  - `SkillScope::Project` 与 `plugin_roots` 仍严格 no-follow（任意深度均拒绝）。
  - 用户一级链接目录内部的子目录（`depth >= 1`）与 `SKILL.md` 仍严格 no-follow，且 bundled 仍优先不可被遮蔽。
- **验证证据（红→绿，Windows 宿主机）**：
  - 红灯 1：`user_scope_allows_top_level_junction_and_keeps_boundaries_windows` 失败（`top-level User junction skill must be discovered`）。
  - 红灯 2：`user_scope_allows_top_level_junction_and_keeps_boundaries_windows` 失败（`discovered path must not carry verbatim prefix for read permission checks: \\?\C:\...`）。
  - 绿灯：`cargo test --manifest-path core/Cargo.toml -p qaqh-skills` **8/8 passed**（0.20s），覆盖：User 一级 Junction 可发现并读取资源且返回路径无 `\\?\` 前缀、嵌套 Junction 被拒、User 根 Junction 被拒、`plugin_roots` Junction 被拒、bundled 不可被 Junction 遮蔽、Project 根/子目录 Junction 继续被拒。

## 未实测范围（宪法第 13 条）

- 本机为 Windows，Linux `openat2(RESOLVE_BENEATH)` 与 Unix 尾 `/` `lstat` / `symlink` / 权限位分支（含新增 `user_scope_allows_top_level_symlink_and_keeps_boundaries_unix`）需由 CI Linux 轮验证。
- `qaqh-core` / `qaqh-engine` / `qaqh-tools` 其余未涉及模块未跑全量测试；未做桌面 GUI 实机联调。
