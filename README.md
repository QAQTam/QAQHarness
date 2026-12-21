# QAQHarness (`27.0.0-rc.4`)

Rust Native AI Agent Harness Monorepo（四 Workspace + 移动端架构：`core/` 核心 + `desktop/` GPUI 桌面端 + `tui/` 终端 UI + `pets/` 原生桌宠 + `mobile/` 移动端工程）。

> 由原 `qaqh-backend`、`qaqh-gpui`、`qaqh-tui-app` 等仓库合流演进而来，统一以 **RingingV3**（强类型 `postcard` + 多路复用帧传输）作为跨端唯一协议。协议修订号以 [`core/crates/qaqh-protocol/protocol_rev.txt`](core/crates/qaqh-protocol/protocol_rev.txt) 为单一来源：当前 `main` 为 `16`（RingingV3 去重与 `GitStatus` 全量透传）。

## 当前状态（2026-12-21）

- **活跃路线**：[`docs/v27.0/V27_0_RC_PLAN.md`](docs/v27.0/V27_0_RC_PLAN.md) — `rc.1` → `rc.6` → `27.0.0` GA。`rc.1` 的三来源 Hooks UI（桌面端 **工具 → Hooks**）、`InspectHooks` / `SetProjectHooksTrust` 信任 RPC 与内置 `qaqh-hooks` 技能已落码。
- **Windows 沙箱**：[`ADR-0080`](docs/adr/0080-windows-mxc-execution-layer-and-linux-freeze.md) 的 Windows 核心已实施并合入 `main`：唯一后端为 MXC ProcessContainer（`mxc-sdk =1.3.0`、`protocol_rev = 14`），旧 `WindowsToken` / `WindowsRedirect` / ProjFS 后端已物理删除；真实行为自检签发证明，失败不回落裸跑。偏差与未验项见 ADR §实施记录（桌面端编译/真实 MXC CI runner、审批 UI 扩展等仍待收口）。Linux/macOS 本阶段冻结。
- **冻结 / 挂起**：`agy` / ACP 复用深化、第三方插件市场清单兼容层不再投入；除 Windows 沙箱重设计外不做底层重构。旧 `alpha/beta` 规划已归档至 [`docs/v27.0/archive/`](docs/v27.0/archive/README.md)。

## 目录结构

- `core/` — **核心 Workspace**（17 个活跃成员 crate + 1 个暂未接线的 `qaqh-harmony-napi`：RingingV3 `qaqh-protocol` / `qaqh-transport` / `qaqh-client`、`qaqh-llm`、`qaqh-engine`、`qaqh-session`、`qaqh-tools`、`qaqh-subagent`、`qaqh-mcp`、`qaqh-skills`、`qaqh-auth`、`qaqh-config`、`qaqh-sandbox`、`qaqh-gitx`、`qaqh-tool-core`、`qaqh-ffi`、`qaqh-core`）
- `desktop/` — **桌面端 Workspace**（纯原生 GPUI 桌面应用 `qaqh-gpui` 及 `qaqh-gpui-{wire,kit,render,session,shell}`，零 WebView，通过 RingingV3 连接核心）
- `tui/` — **终端 UI Workspace**（独立 `qaqh-tui` crate，基于 `ratatui` + RingingV3 直连核心）
- `pets/` — **跨平台原生桌宠 Workspace**（独立 `qaqh-pet` crate，版本 `0.2.0`，`tiny-skia` 纯 CPU 软光栅 + RingingV3；接入计划见 [`PET_CROSS_PLATFORM_REWRITE_PLAN.md`](docs/v27.0/PET_CROSS_PLATFORM_REWRITE_PLAN.md)）
- `mobile/` — **移动端工程**（`mobile/android/` 与 `mobile/harmony/`，分别对接 `core/crates/qaqh-ffi` 与 `core/crates/qaqh-harmony-napi`）
- `docs/` — 全仓架构决策记录（[ADR 索引](docs/adr/README.md)）与版本执行蓝图
- `scripts/` — 六维硬标准静态铁闸（`hard-standard-static.sh`）、跨端联动门禁（`hard-standard-gpui-bridge.sh`）与打包脚本（`package.py`）
- `justfile` — 跨平台（Linux/macOS bash + Windows pwsh7）统一构建、门禁与打包入口
- `package/` — 本地打包产物目录（已忽略不入库）
- `AGENTS.md` — 《项目宪法 v2》

## 快速使用（`just`）

```bash
# 查看全部命令
just

# 全仓零告警检查与六维硬标准门禁
just check
just hs01
just hs05

# 分别测试各端（桌宠单独构建/运行，不进 release 打包流水线）
just test-core
just test-desktop
just test-tui
just test-pet
just run-pet

# 统一发布入口：Windows 出 NSIS 安装包，Linux/macOS 出 tar.gz 归档，产物都落根 package/
# CI Release 也只调这一条命令，本地与发布同口径
just release

# 低内存快速 debug 打包验证
just package-debug

# 安装到本机用户目录（装完可用 `qaqh` / `qaqh-tui` / `qaqh --desktop`）
just install-local
```

安装后在 Linux 或 Windows 终端均支持统一命令入口（见 `core/crates/qaqh-core/src/cli/mod.rs`）：

- `qaqh [resume|doctor]` — 调起同级终端 UI（`qaqh-tui`）
- `qaqh --desktop` — 脱离终端启动原生 GPUI 桌面端（`qaqh-gpui`）
- `qaqh serve [--acp]` — 无头 RingingV3 核心守护（`--acp` 附带 Zed 接入）
- `qaqh run <prompt|->` — 非交互子代理运行
- `qaqh tool list|schema|call` — 沙箱工具直调（不经过 LLM）
- `qaqh acp` — ACP stdio 适配器
- `qaqh status` / `qaqh stop` / `qaqh todo` / `qaqh mcp` / `qaqh marketplace` — 运维与扩展命令
- `qaqh --version` / `qaqh --help` — 统一版本与帮助
