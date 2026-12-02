# ADR-0061 全仓锁定 `nightly-2026-12-02` 与业务层按包 Cranelift 混合编译

状态: 已采纳并实施 · 2026-12-02 · 所有者拍板

## 背景

1. `AGENTS.md` 第 7、11 条曾在 `v4.8` 大改造期撤销 `rust-nightly` 切轨以避免大重构叠加工具有效性风险；此后 `desktop/rust-toolchain.toml` 固定跟随 `stable`，`core/` 无独立 `rust-toolchain.toml`。
2. `nightly-2026-11-14` 起 Rust 官方在 nightly 通道默认启用并行前端（Parallel Frontend），且 `nightly-2026-12-02`（`rustc 1.102.0-nightly (852931e6d 2026-12-01)`）经查官方 dist manifest，其 `rustfmt-preview`、`clippy-preview`、`rust-src`、`rustc-codegen-cranelift-preview` 在 `x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc`、`aarch64-apple-darwin` 三端全部可用。
3. 在 8C / 7.7 GiB RAM 宿主机（统一 `-j2`、`mold 3.0.0`、`line-tables-only`、`debug = 0` for deps）上针对最重前端业务 crate `qaqh-gpui-session` 实测：
   - 全量冷编译（300+ 依赖树）：Stable `1.100.0` `452.46s` → `nightly-2026-12-02` `364.65s`（**1.24×，直降 88s**）；
   - 增量编译+链接（touch `composer_dock.rs`）：Stable `7.49s` → Nightly+LLVM `6.50s`（1.15×）→ **Nightly+Cranelift 按包混合 `4.81s`（1.56×）**；
   - 运行时验证：`qaqh-gpui-session` 全套 38/38 单测（含 `gpui_kit::platform::headless()` 真实无头窗口构造 `SessionStore`）在 Cranelift 产物下 `1.034s` 全绿。
4. 同期将 `justfile` 与 `.github/workflows/ci.yml` 中的 `RUSTFLAGS="-D warnings"` 升级为 Cargo 1.97+ 原生 `CARGO_BUILD_WARNINGS=deny`，经反证实验确认严格拦截 `rustc` 警告（exit 101）且不打穿 300+ 第三方依赖缓存、不覆盖本机 `mold` 配置。

## 决策

1. **单源精确日期锁定**：在仓库根新增唯一 `rust-toolchain.toml`，锁定 `channel = "nightly-2026-12-02"`、`profile = "minimal"`、`components = ["rustfmt", "clippy", "rust-src", "rustc-codegen-cranelift-preview"]`，并物理删除重复的 `desktop/rust-toolchain.toml`。
2. **仅对高频业务层 `dev/test` 启用按包 Cranelift**：
   - `desktop/.cargo/config.toml` 开启 `[unstable] codegen-backend = true`，仅对 `qaqh-gpui-session`、`qaqh-gpui-shell`、`qaqh-gpui` 启用 `codegen-backend = "cranelift"`；
   - `core/.cargo/config.toml` 开启 `[unstable] codegen-backend = true`，仅对 `qaqh-engine`、`qaqh-session`、`qaqh-daemon`、`qaqh-tools` 启用 `codegen-backend = "cranelift"`；
   - 全部第三方重型依赖（`wgpu`、`gpui-*`、`aws-lc-rs`、`tree-sitter`、`alacritty_terminal`、`tokio`、`rusqlite` 等）及**全部 `release` 构建继续走 LLVM**。
3. **源码零 `#![feature(...)]` 红线**：本次切轨只消费工具链与 Cargo `-Z` 红利（并行前端、按包 Cranelift、`rust-src`），**严禁在业务源码中引入非必要 `#![feature(...)]`**，确保代码层保持 Stable 兼容、任何时刻可无痛滚动到新锁定日期或回退 Stable。
4. **双端 `dev` Profile 瘦身与原生零告警**：`core/Cargo.toml` 与 `desktop/Cargo.toml` 统一 `debug = "line-tables-only"`、`split-debuginfo = "unpacked"`、`[profile.dev.package."*"] debug = 0`；`justfile` 与 `.github/workflows/ci.yml` 统一使用 `CARGO_BUILD_WARNINGS=deny`；`.github/workflows/ci.yml` 与 `release.yml` 同步锁定 `nightly-2026-12-02`。
5. **宪法口径同步**：本 ADR 经所有者 2026-12-02 拍板，替代此前 `v4.8` 阶段「取消 `rust-nightly` 切轨」的暂缓决定（`AGENTS.md` 第 7、11 条历史叙述后续按需修订，不影响本决策生效）。

## 修订记录（2026-12-02 · 所有者拍板放宽底层热点 `#![feature]` 边界）

1. **受控放宽**：允许在底层隔离的性能热点 crate（如 `qaqh-protocol`、`qaqh-transport`、`qaqh-llm`、`qaqh-gpui-render`、`qaqh-gpui-session`）按需引入高信噪比 Nightly 特性（如 `portable_simd`、`read_buf`、`allocator_api`、`likely_unlikely`），但**严禁向业务编排层与公共契约签名泄漏不稳定 API**，每个启用点必须伴随本机基准红→绿反证数据。
2. **宿主机硅片校准（Xeon E3-1230 v2 / Ivy Bridge）**：本机无 AVX2 / BMI2 / FMA，具备 `SSE4.2` / `SSSE3` / `POPCNT` / `AES-NI` / `PCLMULQDQ` / `ERMS`，且 KPTI + Retpoline 全开。所有 SIMD 与编译期优化以 **128-bit 整数向量 + 硬件 AES-NI 运行时分发（`is_x86_feature_detected!`）+ 零多余系统调用/堆分配** 为首要准绳；通用 release 产物严禁硬编码 `x86-64-v3`，本地包按需开启 `target-cpu=ivybridge` 或运行时分发。
3. **解除 Core 全局 `opt-level = "z"`**：实测 `opt-level = "z"` 会抑制内联与向量化，导致协议编解码与 ID 校验慢 `1.6×–2.0×`。`core/Cargo.toml` Release Profile 改为 `opt-level = 3`（配合 `lto = "thin"` / 正式打包可覆写 `lto = true`），以 CPU 与内存效率优先。
4. **单点 `deny(unsafe_code)` 与 LLVM 23 PGO（2026-12-02 · 所有者拍板放开单点 `unsafe`）**：
   - `qaqh-protocol` 与 `qaqh-daemon` 由 `#![forbid(unsafe_code)]` 切换为 `#![deny(unsafe_code)]`，并在 `HS-01 gate-9` 强制锁定单点预算：`qaqh-protocol` 仅允许 `src/ids.rs` 1 处 `CompactId::as_str`（私有不可变 UTF-8 切片零二次校验）、`qaqh-daemon` 仅允许 `src/runtime_ops.rs` 1 处 `libmimalloc_sys::mi_collect(true)`（60s 空闲维护窗口归还 OS 页）；其余 5 处 `forbid(unsafe_code)` 守卫保持不变；
   - 基于 LLVM 23 `just pgo-core` 在本机（Xeon E3-1230 v2）实测：纯 PGO 使 `encode_frame(AnswerDelta)` `153.3 → 77.2 ns`（**1.99×**）、`BlockView` 编解码 `1.47×–1.63×`、`SseParser` `1.15×–1.21×`、`session_contents` 透明解压 `200 → 135 µs`（**1.48×**）；叠加 `-C target-cpu=native` 使 `duplex` 双向缓冲收发 `529.2 → 370.4 ns`（**1.43×**）。

## 被否选项

- **跟随浮动 `nightly`**：上游 nightly 偶发组件缺失或编译回归，违背可复现性，必须精确锁定日期。
- **全依赖图强切 Cranelift**：底层重 SIMD / FFI / 汇编依赖（`aws-lc-rs`、`wgpu`、`alacritty_terminal`）可能触碰 Cranelift 边界缺陷，且第三方依赖平时不变动，收益主要来自高频自研业务层。
- **在源码中铺开实验性 `#![feature(...)]`**：会把整个仓库锁死在特定 nightly API 上，大幅抬高后续升级与回退成本。

## 后果

- **正面**：冷编提速 ~24%、日常业务增量提速 ~56%、开发期 `debug` 内存与磁盘占用明显降低；`CARGO_BUILD_WARNINGS=deny` 消除 `check` ↔ `test` 缓存互踩。
- **代价与约束**：
  - 贡献者/CI 首次切入需自动拉取 `nightly-2026-12-02`（含 `rustc-codegen-cranelift-preview`）；
  - 若未来升级锁定日期，必须先核对目标日期 manifest 在 Linux/Windows/macOS 三端 `rustc-codegen-cranelift-preview`、`rustfmt-preview`、`clippy-preview`、`rust-src` 全绿后再整体更新 `rust-toolchain.toml` 与 `.github/workflows/`；
  - 若遇特定平台 Cranelift 代码生成异常，可在本地通过 `--config 'profile.dev.package.<name>.codegen-backend="llvm"'` 或直接移除对应 `.cargo/config.toml` 条目即时回退 LLVM，零代码改动。
