# QAQHarness

Rust Native AI Agent Harness Monorepo（双 Workspace 架构：`core/` 核心 + `desktop/` GPUI 桌面端）。

> 由原 `qaqh-backend`、`qaqh-gpui`、`qaqh-tui-app` 三仓在 `v4.15.0` 封板后按零重写 SHA 三江汇流合并而来，完整保留三仓 2,131+ 笔历史与 `git blame` 血缘，作为 `v27.0.0` 演进唯一主仓。

## 目录结构

- `core/` — **核心 Workspace**（18 个纯血 crate：RingingV3 `qaqh-protocol`/`qaqh-transport`/`qaqh-client`、`qaqh-llm`、`qaqh-engine`、`qaqh-session`、`qaqh-tools`、`qaqh-daemon`、`qaqh-acp` 等）
  - `core/tui/` — 原 `qaqh-tui-app` 历史迁入位（暂不入 `core/Cargo.toml` members，待 `qaqharness-core` 切片收编重构后物理清理）
- `desktop/` — **桌面端 Workspace**（纯原生 GPUI 桌面应用 `qaqh-gpui`，零 WebView，通过 RingingV3 连接核心）
- `docs/` — 全仓架构决策记录（[docs/adr/README.md](docs/adr/README.md)）与版本执行蓝图
- `scripts/` — 六维硬标准静态铁闸（`hard-standard-static.sh`）与跨端联动门禁（`hard-standard-gpui-bridge.sh`）
- `AGENTS.md` — 《项目宪法 v2》

## 常用验证命令（8 GiB RAM 宿主机推荐 `-j2`）

```bash
# 1. HS-01 核心静态反腐铁闸
bash scripts/hard-standard-static.sh --base main

# 2. 核心编译（零告警）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --manifest-path core/Cargo.toml --workspace --lib --bins

# 3. 桌面端编译（零告警）
RUSTFLAGS="-D warnings" cargo check --locked -j2 --manifest-path desktop/Cargo.toml --workspace --lib --bins

# 4. HS-05 双端联动门禁（能力闸 + 桌面编译 + wire/render/session 单测 + 跨进程握手烟测）
bash scripts/hard-standard-gpui-bridge.sh
```
