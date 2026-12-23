# 贡献指南（QAQHarness）

感谢参与 **QAQHarness**！本仓遵循 [AGENTS.md](AGENTS.md) 中的工程准则；以下是日常协作、提交规范、发版与更新日志的精简口径。

---

## 1. 提交规范（Conventional Commits）

所有合入 `main` 的提交请使用 Conventional Commits 格式，Release 更新日志会直接按前缀自动分组：

```text
<type>(<scope>): <简短祈使句摘要>

- 可选：关键改动说明 / 动机 / 影响面

Co-Authored-By: ...   # AI Agent 提交必带实名署名，见 AGENTS.md 第 17 条
```

常用 `<type>`：

| 前缀 | 归入 Release 章节 | 示例 |
|---|---|---|
| `feat` | ✨ 新功能 | `feat(tools): add explore 2.0 repomap` |
| `fix` | 🐛 修复 | `fix(engine): prefix bare node/pnpm versions` |
| `perf` / `refactor` | ⚡ 优化与重构 | `refactor(tools): decouple output budgets` |
| `docs` | 📝 文档 | `docs(adr): add ADR-0085` |
| `chore` / `test` / `ci` | 默认不进入更新要点（`chore(release):` 作为发版摘要入口） | `chore(release): bump to v27.2.0` |

> **安全 Git 纪律**：严禁使用 `git checkout`，请统一使用 `git worktree`、`git switch` 与 `git restore`。

---

## 2. 本地验证与资源保护

- **严禁本机并发运行多个 `cargo`**：每次执行 `cargo` 前先跑守卫脚本确认空闲：
  - Linux / macOS：`bash scripts/cargo-guard.sh`
  - Windows：`pwsh scripts/cargo-guard.ps1`
- **精准验证**：优先跑改动涉及的 crate（如 `cargo test --manifest-path core/Cargo.toml -p <crate> --lib`），避免每改一行就全仓编译或本机频繁 `--release` 打包。
- **统一入口**：装有 `just` 时可直接用 `just check-core`、`just check-desktop`、`just test-desktop`、`just hs05`、`just release`。
- **桌面端规范**：外观改动须遵守 [desktop/docs/DESIGN-LAW.md](desktop/docs/DESIGN-LAW.md)（icon-first、五档字阶、密度预算、仅 `Palette` 语义槽）。

---

## 3. 架构决策（ADR）与协议修订

- 凡涉及契约、权限/沙箱、新工具或架构取舍，均在 [docs/adr/](docs/adr/README.md) 留痕，并如实标注状态（`已采纳` / `实施中` / `已实施`）。
- 触及 `core/crates/qaqh-protocol/` 线缆形状时，必须同步递增 `core/crates/qaqh-protocol/protocol_rev.txt` 并重编所有消费端（握手为 Fail-Closed 严格同版校验）。

---

## 4. 发版、Canary 与更新日志（单源真理）

本仓**不按版本号拆散维护 `update-log-v27-x-y.md` 文件**；更新日志以 **Release commit / tag 正文 + Git 提交历史** 为唯一真相源，由 [`scripts/generate-release-notes.py`](scripts/generate-release-notes.py) 在 CI 发布阶段自动生成：

- **稳定版**：`v27.x.y`（如 `v27.2.0`）
  1. 一键同步版本与 4 个 `Cargo.lock`（`core` / `desktop` / `tui` / `pets`）：`python3 scripts/bump-version.py 27.x.y`（或 `just bump 27.x.y`；canary 同理支持 `27.x.y-canary.N`）。
  2. 提交 `chore(release): bump to v27.x.y`，**在提交正文写 3–6 条面向用户的简明摘要**——该正文会自动置顶为 GitHub Release 的 `## 本版摘要`。
  3. 创建附注 tag 并推送：`git tag -a v27.x.y -m "Release v27.x.y" && git push origin main v27.x.y`。
- **Canary / 预发布版**：`v27.x.y-canary.N`（任意含 `-` 的 tag）
  - CI 自动标记 `prerelease: true` 且**不抢占 `latest`**（`make_latest: false`）；更新日志自动对比上一个 tag（含前一个 canary），实现零维护快速出包。
- **面向未来程序内检查更新**：
  - 稳定通道读取 `GET /repos/QAQTam/QAQHarness/releases/latest`；
  - Canary 通道读取 `GET /repos/QAQTam/QAQHarness/releases` 首个 `prerelease: true` 的 `v*-canary.*`；
  - 直接消费返回的 `tag_name`、`body`（Markdown 摘要）与平台安装包 + `.sha256` 校验资产，无需仓库另存一份更新日志文件。
