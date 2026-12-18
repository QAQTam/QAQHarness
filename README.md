# QAQHarness (`27.0.0-beta.2`)

Rust Native AI Agent Harness Monorepo（四 Workspace + 移动端架构：`core/` 核心 + `desktop/` GPUI 桌面端 + `tui/` 终端 UI + `pets/` 原生桌宠 + `mobile/` 移动端工程）。

> 由原 `qaqh-backend`、`qaqh-gpui`、`qaqh-tui-app` 等仓库合流演进而来，统一以 **RingingV3**（强类型 `postcard` + 多路复用帧传输）作为跨端唯一协议。

## 目录结构

- `core/` — **核心 Workspace**（17 个活跃成员 crate + 1 个暂未接线的 `qaqh-harmony-napi`：RingingV3 `qaqh-protocol` / `qaqh-transport` / `qaqh-client`、`qaqh-llm`、`qaqh-engine`、`qaqh-session`、`qaqh-tools`、`qaqh-subagent`、`qaqh-mcp`、`qaqh-skills`、`qaqh-auth`、`qaqh-config`、`qaqh-sandbox`、`qaqh-gitx`、`qaqh-tool-core`、`qaqh-ffi`、`qaqh-core`）
- `desktop/` — **桌面端 Workspace**（纯原生 GPUI 桌面应用 `qaqh-gpui` 及 `qaqh-gpui-{wire,kit,render,session,shell}`，零 WebView，通过 RingingV3 连接核心）
- `tui/` — **终端 UI Workspace**（独立 `qaqh-tui` crate，基于 `ratatui` + RingingV3 直连核心）
- `pets/` — **跨平台原生桌宠 Workspace**（独立 `qaqh-pet` crate，基于 `tiny-skia` 纯 CPU 软光栅 + RingingV3）
- `mobile/` — **移动端工程**（`mobile/android/` 与 `mobile/harmony/`，分别对接 `core/crates/qaqh-ffi` 与 `core/crates/qaqh-harmony-napi`）
- `docs/` — 全仓架构决策记录（[docs/adr/README.md](docs/adr/README.md)）与版本执行蓝图
- `scripts/` — 六维硬标准静态铁闸（`hard-standard-static.sh`）、跨端联动门禁（`hard-standard-gpui-bridge.sh`）与跨平台打包脚本（`package.py`）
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

# 分别测试各端
just test-core
just test-desktop
just test-tui
just test-pet

# 一键三端发布流水线（core → desktop → tui → package/）
just release

# 低内存快速 debug 打包验证
just package-debug

# 安装到本机用户目录（装完可用 `qaqh` / `qaqh-tui` / `qaqh --desktop`）
just install-local
```

安装后在 Linux 或 Windows 终端均支持统一命令入口（见 `core/crates/qaqh-core/src/cli/mod.rs`）：
- `qaqh [resume|doctor]` — 调起同级终端 UI（`qaqh-tui`）
- `qaqh --desktop` — 脱离终端启动原生 GPUI 桌面端（`qaqh-gpui`）
- `qaqh serve` / `qaqh run` / `qaqh tool` / `qaqh acp` / `qaqh status` / `qaqh stop` / `qaqh todo` / `qaqh mcp` / `qaqh marketplace` — 无头核心守护、非交互子代理运行、沙箱工具直调与 ACP 适配器
