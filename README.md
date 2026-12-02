# QAQHarness (`27.0.0-alpha.1`)

Rust Native AI Agent Harness Monorepo（双 Workspace 架构：`core/` 核心 + `desktop/` GPUI 桌面端）。

> 由原 `qaqh-backend`、`qaqh-gpui`、`qaqh-tui-app` 三仓在 `v4.15.0` 封板后按零重写 SHA 三江汇流合并而来，完整保留三仓 2,131+ 笔历史与 `git blame` 血缘，自 `27.0.0-alpha.0` 起统一版本演进。

## 目录结构

- `core/` — **核心 Workspace**（18 个纯血 crate：RingingV3 `qaqh-protocol`/`qaqh-transport`/`qaqh-client`、`qaqh-llm`、`qaqh-engine`、`qaqh-session`、`qaqh-tools`、`qaqharness-core`（`qaqh` 多形态二进制 + SDK） 等）
  - `core/tui/` — 原 `qaqh-tui-app` 历史迁入位（暂不入 `core/Cargo.toml` members，待 `qaqharness-core` 切片收编重构后物理清理）
- `desktop/` — **桌面端 Workspace**（纯原生 GPUI 桌面应用 `qaqh-gpui`，零 WebView，通过 RingingV3 连接核心）
- `docs/` — 全仓架构决策记录（[docs/adr/README.md](docs/adr/README.md)）与版本执行蓝图
- `scripts/` — 六维硬标准静态铁闸（`hard-standard-static.sh`）、跨端联动门禁（`hard-standard-gpui-bridge.sh`）与跨平台打包脚本（`package.py`）
- `justfile` — 跨平台（Linux/macOS bash + Windows pwsh7）统一构建、门禁与打包入口
- `package/` — 本地打包产物目录（已忽略不入库）
- `AGENTS.md` — 《项目宪法 v2》

## 快速使用（`just`）

```bash
# 查看全部命令
just

# 双端零告警检查与六维硬标准门禁
just check
just hs01
just hs05

# 一键三步发布流水线（1 编核心 → 2 编桌面 → 3 打包到 package/）
just release

# 低内存快速 debug 打包验证
just package-debug

# 安装到本机用户目录（装完直接全局可用 `qaqh` 与 `qaqh --desktop`）
just install-local
```

安装后在 Linux 或 Windows 终端均支持统一命令入口：
- `qaqh` — 启动终端 TUI（`27.0.0-alpha.0` 为过渡提示，随 `qaqharness-core` 切片接入原生 TUI）
- `qaqh --desktop` — 脱离终端启动原生 GPUI 桌面端
- `qaqh serve` / `qaqh status` / `qaqh stop` / `qaqh acp` — 无头核心守护与 ACP 适配器
