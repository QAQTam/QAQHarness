# ADR-0081: 统一发布打包入口与 CI Release 产物口径

- 状态：已采纳（本地静态验证通过；GitHub Actions 实跑未验）· 2026-12-21
- 关联：ADR-0028（tag ≠ LTS）、ADR-0063 / ADR-0066（打包二进制口径）、ADR-0080（`MXC_TELEMETRY_COMPONENT_PATH` 必须在构建/运行中保持不可路由）

## 1. 背景

`.github/workflows/release.yml` 在 `3914bb6e` 修复 monorepo 路径后仍只做一件事：
`cargo build --locked --release -p qaqh-core`，再把单个 `qaqh(.exe)` 打成 zip/tar.gz 发到 GitHub Release。
桌面端 `qaqh-gpui`、终端 `qaqh-tui`、桌宠 `qaqh-pet` 全部缺席——用户拿到的不是产品，只是后端守护进程。

与此同时本地已有两套彼此分裂的打包口径：

| 入口 | 平台 | 脚本 | 产物位置 | 交付内容 |
| --- | --- | --- | --- | --- |
| `just package` | 全平台 | `scripts/package.py` | 根 `package/` | core + desktop + tui 三个二进制 + 安装/卸载脚本 + 归档 + `.sha256` |
| `just nsis` | Windows | `scripts/nsis-package.ps1` | `desktop/target/<profile>` | core + desktop + tui + pet 四个二进制经 cargo-packager 打成 NSIS `setup.exe` |
| `just release` | 全平台 | justfile 依赖链 | 根 `package/` | 仅 build core/desktop/tui + `just package` |

CI 与本地不一致，Windows 与 Unix 不一致，产物目录也不一致。

## 2. 决策

1. **唯一对外发布命令：`just release [profile]`**。平台差异封在配方实现内，调用方（CI、文档、人）不再区分 `nsis` 与 `package`：
   - Windows → `just nsis`（NSIS 安装包）
   - Linux/macOS → `build-core` + `build-desktop` + `build-tui` + `just package`（tar.gz 归档）
   - `nsis` / `package` 降级为内部实现配方，不再作为发布入口宣传。
2. **产物统一落根目录 `package/`**（已被 `.gitignore` 忽略）。Windows 不再把安装包留在 `desktop/target/<profile>`。
3. `scripts/nsis-package.ps1` 把 `--out-dir` 改到根 `package/`，四个裸名二进制仍暂存到 `desktop/target/<profile>`：cargo-packager 0.11.8 从 cargo metadata 派生 `binaries_dir`（即 `<desktop target>/<profile>`），它**不跟随** `--out-dir`。后续实测确认 `--binaries-dir` 命令行参数在该版本根本未被读取（no-op），已从调用中移除；ADR-0082 的 `--config` 路径则在配置 JSON 里显式写 `binaries_dir`。
4. NSIS 产物按发现式定位，并写同名 `.sha256` 旁车，与 `package.py` 归档口径一致。
5. `.github/workflows/release.yml` 不再手写 `cargo build` / `7z` / `tar`：
   - 新增 `extractions/setup-just@v2`；
   - `Swatinem/rust-cache` 覆盖 `core` / `desktop` / `tui` / `pets` 四个 workspace；
   - build job 只跑 `just release`，上传 `package/*.exe|*.zip|*.tar.gz|*.sha256`；
   - publish job 把下载到的产物原样交给 `softprops/action-gh-release`；
   - 保留 `MXC_TELEMETRY_COMPONENT_PATH: ""`（ADR-0080）与 `prerelease` / `make_latest` 语义。
6. `nsis-package.ps1` 增加版本 Fail-Closed：从 `core/Cargo.toml` 的 `[workspace.package]` 读期望版本，要求 `qaqh --version` 精确等于 `qaqh <version>`（原实现只校验形状 `^qaqh \d`）。

## 3. 被否决方案

- **保留 `just nsis` / `just package` 两个发布入口，只在 CI 里按 OS 分派**：调用方仍要记两套命令，与“统一”目标相悖。
- **Windows 也改用 `package.py` 的 zip 归档**：放弃已验证的 NSIS 安装体验（PATH 追加、卸载入口），属于倒退。
- **把 NSIS 输出继续放 `desktop/target/<profile>`，CI 去那个路径捞**：目录分散，且 target 是构建缓存目录，不适合作为发布产物源。
- **用 `--binaries-dir` CLI 参数保证二进制可见**：读源码并实测确认 0.11.8 从未读取该参数；真正生效的是 cargo metadata 派生的 `binaries_dir`，因此该参数已从脚本移除。

## 4. 打包链路上暴露的既有门禁违规（附属修复）

首次实跑 `just nsis` 在 `build-desktop` 的 `check-capabilities.py` 处失败：`bridge.rs` 已涨到 672 行，超过 ADR-0042 与多份 v27 计划共同确立的 **≤650 行硬闸**。根因是 `77a0f25f` 为 Fs/Gitx 域各加了 12 行枚举变体（647 → 672），并非闸门过时。

**否决“把 650 改成 700”**：那是防御性放宽，直接违背 ADR-0042 的腰斩判据。改为把两个纯数据信封 `BridgeMsg` / `BridgeRequest` 整体移到新文件 `bridge/messages.rs`（161 行），`bridge.rs` 只留 `pub use messages::{BridgeMsg, BridgeRequest};` 薄接线；外部路径 `qaqh_gpui_wire::bridge::BridgeMsg` 不变。`bridge.rs` 落回 **525 行**，闸门绿。

为避免 `use super::*` 的隐式依赖导致零告警检查失败，三个子模块（`requests` / `streams` / `attach`）改为显式声明各自用到的 `qaqh_protocol` 类型。

## 5. 未验范围

- GitHub Actions 三平台实跑（含 windows-latest 上 cargo-packager 自动安装与 NSIS 产物名）尚未触发，需在下一个 `v*` tag 或 `workflow_dispatch` 验证。
- 本地已验证：`just --dry-run`、YAML / Python 结构、`PSParser` 语法、版本正则；`cargo-packager --binaries-dir <desktop-target>/<profile> --out-dir <tmp>` 实测产出 `qaqh-gpui_27.0.0-rc.4_x64-setup.exe`（29.3 MiB）；`check-capabilities.py` 绿（`bridge.rs=525`）；`cargo check -p qaqh-gpui-wire --lib`（`warnings=deny`）绿；desktop 全 workspace `cargo check --lib --bins` 绿；`cargo test -p qaqh-gpui-wire --lib` 3/3 绿。未在本地重跑完整 `just release` 的四二进制 release 重编（宿主机资源保护）。
- Windows 上 `cargo check --workspace` 仍有一条**既有**告警 `tray/mod.rs` 的 `DialogUnavailable` 未被构造（`tray/linux.rs` 才构造它）；CI 桌面 job 跑在 Linux，不触发；与本改动无关，未在本次收口。
- `qaqh-gpui` 真实 GUI 行为不在本 ADR 范围。

## 6. 回滚

删除 `justfile` 平台分派的 `release` 配方、恢复 `scripts/nsis-package.ps1` 的 `$outDir` 与发现路径、恢复 `release.yml` 旧 build job；若同时回滚桥拆分，需把 `bridge/messages.rs` 两个枚举搬回 `bridge.rs` 并恢复子模块原导入。本改动不触碰任何协议/存储契约。
